//! dx Language Server — LSP server for dx/Python files.
//!
//! Provides diagnostics (parse + type errors), hover (inferred types),
//! go-to-definition, find references, completions, and code actions.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer, LspService, Server};

use dx_ir::uir::{
    Comprehension, Expr, ExprKind, FStringPart, Module, Param, Stmt, StmtKind,
};

// ── Document state ──

struct DocumentState {
    source: String,
    /// Hash of full source text for fast unchanged detection.
    source_hash: u64,
    /// Cached bindings from last check: name -> (resolved type string, definition span).
    bindings: Vec<(String, String, dx_ir::Span)>,
    /// Whether each binding is a function (for completion item kind).
    binding_is_fn: Vec<bool>,
    /// Definition sites: (name, span).
    definitions: Vec<(String, dx_ir::Span)>,
    /// Reference/usage sites: (name, span).
    references: Vec<(String, dx_ir::Span)>,
    /// Per-function source hashes for future incremental checking.
    #[allow(dead_code)]
    fun_hashes: HashMap<String, u64>,
}

// ── Backend ──

struct Backend {
    client: Client,
    documents: Mutex<HashMap<Url, DocumentState>>,
}

impl Backend {
    fn new(client: Client) -> Self {
        Self {
            client,
            documents: Mutex::new(HashMap::new()),
        }
    }

    /// Compute a hash for a string.
    fn hash_source(s: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        s.hash(&mut hasher);
        hasher.finish()
    }

    /// Parse + type-check source, publish diagnostics, cache bindings.
    /// Skips all work if source text is unchanged since last check.
    async fn check_document(&self, uri: &Url, source: &str) {
        let new_hash = Self::hash_source(source);

        // Fast path: skip if source unchanged (diagnostics already published).
        {
            let docs = self.documents.lock().unwrap();
            if let Some(doc) = docs.get(uri) {
                if doc.source_hash == new_hash {
                    return;
                }
            }
        }

        let tokens = dx_parser::Lexer::new(source, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        let result = dx_check::Checker::new().check_module(&module);

        // Convert errors to LSP diagnostics.
        let diagnostics: Vec<Diagnostic> = result
            .errors
            .iter()
            .map(|err| {
                let range = span_to_range(source, err.span);
                let message = format!("{err}");
                let severity = classify_severity(&message);
                Diagnostic {
                    range,
                    severity: Some(severity),
                    source: Some("dx".to_string()),
                    message,
                    ..Default::default()
                }
            })
            .collect();

        // Resolve binding types using the final substitution.
        let bindings: Vec<(String, String, dx_ir::Span)> = result
            .bindings
            .iter()
            .map(|(name, ty, span)| {
                let display = result.subst.display_type(ty);
                (name.clone(), display, *span)
            })
            .collect();

        // Track whether each binding is a function type.
        let binding_is_fn: Vec<bool> = result
            .bindings
            .iter()
            .map(|(_, ty, _)| matches!(ty, dx_ir::types::Type::Fun { .. }))
            .collect();

        // Extract definition sites from bindings.
        let definitions: Vec<(String, dx_ir::Span)> = result
            .bindings
            .iter()
            .map(|(name, _, span)| (name.clone(), *span))
            .collect();

        // Walk the AST to collect all identifier references.
        let references = collect_references(&module);

        // Compute per-function source hashes for future incremental checking.
        let fun_hashes = compute_fun_hashes(source, &module);

        // Update cached state.
        {
            let mut docs = self.documents.lock().unwrap();
            docs.insert(
                uri.clone(),
                DocumentState {
                    source: source.to_string(),
                    source_hash: new_hash,
                    bindings,
                    binding_is_fn,
                    definitions,
                    references,
                    fun_hashes,
                },
            );
        }

        self.client
            .publish_diagnostics(uri.clone(), diagnostics, None)
            .await;
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, _: InitializeParams) -> Result<InitializeResult> {
        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                definition_provider: Some(OneOf::Left(true)),
                references_provider: Some(OneOf::Left(true)),
                completion_provider: Some(CompletionOptions::default()),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                ..Default::default()
            },
            server_info: Some(ServerInfo {
                name: "dx-lsp".to_string(),
                version: Some("0.1.0".to_string()),
            }),
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "dx language server initialized")
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    // ── Document synchronization ──

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let source = params.text_document.text;
        self.check_document(&uri, &source).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        // Full sync — take the last content change.
        if let Some(change) = params.content_changes.into_iter().last() {
            self.check_document(&uri, &change.text).await;
        }
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        let uri = params.text_document.uri;
        // Re-check from cached source (didChange should have updated it).
        let source = {
            let docs = self.documents.lock().unwrap();
            docs.get(&uri).map(|d| d.source.clone())
        };
        if let Some(source) = source {
            self.check_document(&uri, &source).await;
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        // Clear diagnostics.
        self.client
            .publish_diagnostics(uri.clone(), vec![], None)
            .await;
        // Remove cached state.
        let mut docs = self.documents.lock().unwrap();
        docs.remove(&uri);
    }

    // ── Hover ──

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let docs = self.documents.lock().unwrap();
        let doc = match docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };

        // Find the word at cursor position.
        let offset = position_to_offset(&doc.source, position);
        let word = word_at_offset(&doc.source, offset);
        if word.is_empty() {
            return Ok(None);
        }

        // Look up binding by name — find the latest binding with this name
        // whose definition span is before (or contains) the cursor.
        let mut best: Option<&str> = None;
        for (name, type_str, _span) in &doc.bindings {
            if name == &word {
                best = Some(type_str.as_str());
            }
        }

        match best {
            Some(type_str) => Ok(Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: format!("```\n{word}: {type_str}\n```"),
                }),
                range: None,
            })),
            None => Ok(None),
        }
    }

    // ── Go-to-definition ──

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let docs = self.documents.lock().unwrap();
        let doc = match docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };

        let offset = position_to_offset(&doc.source, position);
        let word = word_at_offset(&doc.source, offset);
        if word.is_empty() {
            return Ok(None);
        }

        // Find the definition whose span is closest before (or at) the cursor.
        let mut best: Option<&dx_ir::Span> = None;
        for (name, span) in &doc.definitions {
            if name == &word && (span.start as usize) <= offset {
                // Pick the latest definition that is still before the cursor.
                match best {
                    None => best = Some(span),
                    Some(prev) if span.start >= prev.start => best = Some(span),
                    _ => {}
                }
            }
        }

        match best {
            Some(span) => {
                let range = span_to_range(&doc.source, *span);
                Ok(Some(GotoDefinitionResponse::Scalar(Location {
                    uri: uri.clone(),
                    range,
                })))
            }
            None => Ok(None),
        }
    }

    // ── Find references ──

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let uri = &params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;

        let docs = self.documents.lock().unwrap();
        let doc = match docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };

        let offset = position_to_offset(&doc.source, position);
        let word = word_at_offset(&doc.source, offset);
        if word.is_empty() {
            return Ok(None);
        }

        let mut locations: Vec<Location> = Vec::new();

        // Include definition sites if requested.
        if params.context.include_declaration {
            for (name, span) in &doc.definitions {
                if name == &word {
                    locations.push(Location {
                        uri: uri.clone(),
                        range: span_to_range(&doc.source, *span),
                    });
                }
            }
        }

        // Include all reference sites.
        for (name, span) in &doc.references {
            if name == &word {
                locations.push(Location {
                    uri: uri.clone(),
                    range: span_to_range(&doc.source, *span),
                });
            }
        }

        if locations.is_empty() {
            Ok(None)
        } else {
            Ok(Some(locations))
        }
    }

    // ── Completions ──

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let uri = &params.text_document_position.text_document.uri;

        let docs = self.documents.lock().unwrap();
        let doc = match docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };

        // Collect all unique binding names with their completion kind.
        let mut seen = HashMap::new();
        for (i, (name, type_str, _span)) in doc.bindings.iter().enumerate() {
            let is_fn = doc.binding_is_fn.get(i).copied().unwrap_or(false);
            // Later bindings override earlier ones (same name).
            seen.insert(name.clone(), (type_str.clone(), is_fn));
        }

        let items: Vec<CompletionItem> = seen
            .into_iter()
            .map(|(name, (type_str, is_fn))| {
                let kind = if is_fn {
                    CompletionItemKind::FUNCTION
                } else {
                    CompletionItemKind::VARIABLE
                };
                CompletionItem {
                    label: name,
                    kind: Some(kind),
                    detail: Some(type_str),
                    ..Default::default()
                }
            })
            .collect();

        Ok(Some(CompletionResponse::Array(items)))
    }

    // ── Code actions ──

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = &params.text_document.uri;

        let docs = self.documents.lock().unwrap();
        let doc = match docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };

        let mut actions: Vec<CodeActionOrCommand> = Vec::new();

        // For each binding in the visible range that lacks a type annotation,
        // offer an "Add type annotation" action.
        for (name, type_str, span) in &doc.bindings {
            let range = span_to_range(&doc.source, *span);
            // Check if the binding range overlaps with the requested range.
            if !ranges_overlap(&range, &params.range) {
                continue;
            }

            // Build a text edit that inserts `: TYPE` after the name in the source.
            // For simplicity: the annotation replaces the binding name span with
            // `name: TYPE`.
            let annotated = format!("{name}: {type_str}");
            let edit = TextEdit {
                range,
                new_text: annotated,
            };

            let mut changes = HashMap::new();
            changes.insert(uri.clone(), vec![edit]);

            let action = CodeAction {
                title: format!("Add type annotation: {type_str}"),
                kind: Some(CodeActionKind::QUICKFIX),
                edit: Some(WorkspaceEdit {
                    changes: Some(changes),
                    ..Default::default()
                }),
                ..Default::default()
            };
            actions.push(CodeActionOrCommand::CodeAction(action));
        }

        if actions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(actions))
        }
    }
}

// ── Per-function hashing ──

/// Compute a hash for each function's source text within the module.
/// This enables future per-function incremental type checking.
fn compute_fun_hashes(source: &str, module: &Module) -> HashMap<String, u64> {
    let mut hashes = HashMap::new();
    for stmt in &module.stmts {
        if let StmtKind::FunDef(fun) = &stmt.kind {
            let start = fun.span.start as usize;
            let end = (fun.span.end as usize).min(source.len());
            if start <= end && end <= source.len() {
                let mut hasher = DefaultHasher::new();
                source[start..end].hash(&mut hasher);
                hashes.insert(fun.name.clone(), hasher.finish());
            }
        }
    }
    hashes
}

// ── AST walker for references ──

/// Walk the parsed AST module and collect all `ExprKind::Ident` occurrences.
fn collect_references(module: &Module) -> Vec<(String, dx_ir::Span)> {
    let mut refs = Vec::new();
    for stmt in &module.stmts {
        collect_refs_stmt(stmt, &mut refs);
    }
    refs
}

fn collect_refs_stmt(stmt: &Stmt, refs: &mut Vec<(String, dx_ir::Span)>) {
    match &stmt.kind {
        StmtKind::Assign { target: _, type_annot: _, value } => {
            collect_refs_expr(value, refs);
        }
        StmtKind::Reassign { target, value } => {
            collect_refs_expr(target, refs);
            collect_refs_expr(value, refs);
        }
        StmtKind::FunDef(fun) => {
            for param in &fun.params {
                collect_refs_param(param, refs);
            }
            for s in &fun.body {
                collect_refs_stmt(s, refs);
            }
        }
        StmtKind::ClassDef(cls) => {
            for base in &cls.bases {
                collect_refs_expr(base, refs);
            }
            for s in &cls.body {
                collect_refs_stmt(s, refs);
            }
        }
        StmtKind::EffectDef(eff) => {
            for op in &eff.operations {
                for param in &op.params {
                    collect_refs_param(param, refs);
                }
            }
        }
        StmtKind::Return(Some(e)) => collect_refs_expr(e, refs),
        StmtKind::Return(None) => {}
        StmtKind::Expr(e) => collect_refs_expr(e, refs),
        StmtKind::For { target: _, iter, body, else_body, .. } => {
            collect_refs_expr(iter, refs);
            for s in body {
                collect_refs_stmt(s, refs);
            }
            if let Some(body) = else_body {
                for s in body {
                    collect_refs_stmt(s, refs);
                }
            }
        }
        StmtKind::While { cond, body, else_body } => {
            collect_refs_expr(cond, refs);
            for s in body {
                collect_refs_stmt(s, refs);
            }
            if let Some(body) = else_body {
                for s in body {
                    collect_refs_stmt(s, refs);
                }
            }
        }
        StmtKind::If { branches, else_body } => {
            for (cond, body) in branches {
                collect_refs_expr(cond, refs);
                for s in body {
                    collect_refs_stmt(s, refs);
                }
            }
            if let Some(els) = else_body {
                for s in els {
                    collect_refs_stmt(s, refs);
                }
            }
        }
        StmtKind::With { context, name: _, body, .. } => {
            collect_refs_expr(context, refs);
            for s in body {
                collect_refs_stmt(s, refs);
            }
        }
        StmtKind::Decorated { decorators, inner } => {
            for d in decorators {
                collect_refs_expr(d, refs);
            }
            collect_refs_stmt(inner, refs);
        }
        StmtKind::Rewrite(rw) => {
            for param in &rw.params {
                collect_refs_param(param, refs);
            }
            for s in &rw.body {
                collect_refs_stmt(s, refs);
            }
        }
        StmtKind::ComptimeIf { branches, else_body } => {
            for (cond, body) in branches {
                collect_refs_expr(cond, refs);
                for s in body {
                    collect_refs_stmt(s, refs);
                }
            }
            if let Some(els) = else_body {
                for s in els {
                    collect_refs_stmt(s, refs);
                }
            }
        }
        StmtKind::Match { subject, arms } => {
            collect_refs_expr(subject, refs);
            for arm in arms {
                collect_refs_expr(&arm.pattern, refs);
                if let Some(guard) = &arm.guard {
                    collect_refs_expr(guard, refs);
                }
                for s in &arm.body {
                    collect_refs_stmt(s, refs);
                }
            }
        }
        StmtKind::Try { try_body, except_handlers, else_body, finally_body } => {
            for s in try_body { collect_refs_stmt(s, refs); }
            for handler in except_handlers {
                if let Some(exc_type) = &handler.exception_type {
                    collect_refs_expr(exc_type, refs);
                }
                for s in &handler.body { collect_refs_stmt(s, refs); }
            }
            if let Some(body) = else_body {
                for s in body { collect_refs_stmt(s, refs); }
            }
            if let Some(body) = finally_body {
                for s in body { collect_refs_stmt(s, refs); }
            }
        }
        StmtKind::Raise { exception, cause } => {
            if let Some(e) = exception { collect_refs_expr(e, refs); }
            if let Some(c) = cause { collect_refs_expr(c, refs); }
        }
        StmtKind::Import(_) | StmtKind::Pass | StmtKind::Break | StmtKind::Continue => {}
        StmtKind::TypeClassDef(_) | StmtKind::InstanceDef(_) => {}
        StmtKind::Global(_) | StmtKind::Nonlocal(_) => {}
        StmtKind::Delete(targets) => {
            for t in targets { collect_refs_expr(t, refs); }
        }
        StmtKind::Assert { test, msg } => {
            collect_refs_expr(test, refs);
            if let Some(m) = msg { collect_refs_expr(m, refs); }
        }
    }
}

fn collect_refs_expr(expr: &Expr, refs: &mut Vec<(String, dx_ir::Span)>) {
    match &expr.kind {
        ExprKind::Ident(name) => {
            refs.push((name.clone(), expr.span));
        }
        ExprKind::Member { obj, field: _ } => {
            collect_refs_expr(obj, refs);
        }
        ExprKind::BinOp { op: _, left, right } => {
            collect_refs_expr(left, refs);
            collect_refs_expr(right, refs);
        }
        ExprKind::UnaryOp { op: _, operand } => {
            collect_refs_expr(operand, refs);
        }
        ExprKind::Call { func, args, kwargs } => {
            collect_refs_expr(func, refs);
            for a in args {
                collect_refs_expr(a, refs);
            }
            for (_, v) in kwargs {
                collect_refs_expr(v, refs);
            }
        }
        ExprKind::Index { obj, index } => {
            collect_refs_expr(obj, refs);
            collect_refs_expr(index, refs);
        }
        ExprKind::Lambda { params, body } => {
            for p in params {
                collect_refs_param(p, refs);
            }
            collect_refs_expr(body, refs);
        }
        ExprKind::List(elts) | ExprKind::Tuple(elts) | ExprKind::Set(elts) => {
            for e in elts {
                collect_refs_expr(e, refs);
            }
        }
        ExprKind::Dict(pairs) => {
            for (k, v) in pairs {
                collect_refs_expr(k, refs);
                collect_refs_expr(v, refs);
            }
        }
        ExprKind::ListComp { elt, generators } => {
            collect_refs_expr(elt, refs);
            for comp in generators {
                collect_refs_comprehension(comp, refs);
            }
        }
        ExprKind::FString(parts) => {
            for part in parts {
                match part {
                    FStringPart::Expr(e) | FStringPart::ExprWithSpec(e, _) => collect_refs_expr(e, refs),
                    _ => {}
                }
            }
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            collect_refs_expr(cond, refs);
            collect_refs_expr(then_expr, refs);
            collect_refs_expr(else_expr, refs);
        }
        ExprKind::Perform(e) => collect_refs_expr(e, refs),
        ExprKind::Derivative { body, wrt } => {
            collect_refs_expr(body, refs);
            collect_refs_expr(wrt, refs);
        }
        ExprKind::Grad { func, wrt } => {
            collect_refs_expr(func, refs);
            if let Some(w) = wrt {
                collect_refs_expr(w, refs);
            }
        }
        ExprKind::Resume(e) => collect_refs_expr(e, refs),
        ExprKind::Await(e) => collect_refs_expr(e, refs),
        ExprKind::Yield(Some(e)) => collect_refs_expr(e, refs),
        ExprKind::YieldFrom(e) => collect_refs_expr(e, refs),
        ExprKind::Starred(e) => collect_refs_expr(e, refs),
        ExprKind::Walrus { target: _, value } => {
            collect_refs_expr(value, refs);
        }
        ExprKind::Slice { start, stop, step } => {
            if let Some(s) = start { collect_refs_expr(s, refs); }
            if let Some(s) = stop { collect_refs_expr(s, refs); }
            if let Some(s) = step { collect_refs_expr(s, refs); }
        }
        // Literals and None — no references.
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::None
        | ExprKind::Yield(None) => {}
    }
}

fn collect_refs_param(param: &Param, refs: &mut Vec<(String, dx_ir::Span)>) {
    if let Some(default) = &param.default {
        collect_refs_expr(default, refs);
    }
}

fn collect_refs_comprehension(comp: &Comprehension, refs: &mut Vec<(String, dx_ir::Span)>) {
    collect_refs_expr(&comp.iter, refs);
    for cond in &comp.conds {
        collect_refs_expr(cond, refs);
    }
}

// ── Helpers ──

/// Convert a `Span` (byte offsets) to an LSP `Range` (line/column).
fn span_to_range(source: &str, span: dx_ir::Span) -> Range {
    let start = offset_to_position(source, span.start as usize);
    let end = offset_to_position(source, span.end as usize);
    Range { start, end }
}

/// Convert a byte offset to an LSP `Position` (0-based line and character).
fn offset_to_position(source: &str, offset: usize) -> Position {
    let offset = offset.min(source.len());
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, ch) in source.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    Position::new(line, col)
}

/// Convert an LSP `Position` to a byte offset.
fn position_to_offset(source: &str, pos: Position) -> usize {
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, ch) in source.char_indices() {
        if line == pos.line && col == pos.character {
            return i;
        }
        if ch == '\n' {
            if line == pos.line {
                // Cursor is past end of line — clamp to newline.
                return i;
            }
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    source.len()
}

/// Extract the identifier word surrounding a byte offset.
fn word_at_offset(source: &str, offset: usize) -> String {
    let bytes = source.as_bytes();
    if offset >= bytes.len() {
        return String::new();
    }

    // Find start of word.
    let mut start = offset;
    while start > 0 && is_ident_char(bytes[start - 1]) {
        start -= 1;
    }

    // Find end of word.
    let mut end = offset;
    while end < bytes.len() && is_ident_char(bytes[end]) {
        end += 1;
    }

    if start == end {
        return String::new();
    }

    source[start..end].to_string()
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Check if two LSP ranges overlap.
fn ranges_overlap(a: &Range, b: &Range) -> bool {
    !(a.end.line < b.start.line
        || (a.end.line == b.start.line && a.end.character < b.start.character)
        || b.end.line < a.start.line
        || (b.end.line == a.start.line && b.end.character < a.start.character))
}

/// Classify diagnostic severity from error message.
fn classify_severity(msg: &str) -> DiagnosticSeverity {
    // Dimension mismatches (numeric expected/got) are hard errors.
    if is_dimension_error(msg) {
        return DiagnosticSeverity::ERROR;
    }
    // Undefined variables, arity mismatches, infinite types are errors.
    if msg.contains("undefined variable")
        || msg.contains("arity mismatch")
        || msg.contains("infinite type")
        || msg.contains("cannot reassign")
        || msg.contains("unhandled effect")
        || msg.contains("duplicate definition")
    {
        return DiagnosticSeverity::ERROR;
    }
    // Type mismatches are errors by default.
    if msg.contains("type mismatch") {
        return DiagnosticSeverity::ERROR;
    }
    // Fallback.
    DiagnosticSeverity::WARNING
}

/// Check if an error message describes a dimension mismatch.
fn is_dimension_error(msg: &str) -> bool {
    if let Some(idx) = msg.find("expected ") {
        let after = &msg[idx + 9..];
        if let Some(comma) = after.find(", got ") {
            let expected_part = &after[..comma];
            let got_part = &after[comma + 6..];
            return expected_part.chars().all(|c| c.is_ascii_digit())
                && got_part.trim().chars().all(|c| c.is_ascii_digit());
        }
    }
    false
}

// ── Entry point ──

#[tokio::main]
async fn main() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(|client| Backend::new(client));
    Server::new(stdin, stdout, socket).serve(service).await;
}
