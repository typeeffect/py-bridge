//! Lint rules — each function walks the UIR AST and returns diagnostics.

use dx_ir::Span;
use dx_ir::uir::*;
use crate::{Fix, LintDiagnostic, Severity};
use std::collections::HashSet;

// ── Helpers ──

/// Python builtins that should not be shadowed.
const PYTHON_BUILTINS: &[&str] = &[
    "list", "dict", "set", "tuple", "type", "int", "float", "str", "bool",
    "bytes", "object", "range", "len", "print", "input", "open", "map",
    "filter", "zip", "enumerate", "sorted", "reversed", "sum", "min", "max",
    "abs", "round", "hash", "id", "isinstance", "issubclass", "super",
    "property", "staticmethod", "classmethod", "iter", "next", "any", "all",
    "repr", "format", "chr", "ord", "hex", "oct", "bin", "pow", "divmod",
    "complex", "memoryview", "frozenset", "bytearray", "slice", "vars",
    "dir", "globals", "locals", "exec", "eval", "compile",
    "breakpoint", "callable", "delattr", "getattr", "hasattr", "setattr",
    "Exception", "ValueError", "TypeError", "KeyError", "IndexError",
    "RuntimeError", "StopIteration", "NotImplementedError",
];

fn collect_idents_from_expr(expr: &Expr, out: &mut HashSet<String>) {
    match &expr.kind {
        ExprKind::Ident(name) => { out.insert(name.clone()); }
        ExprKind::Member { obj, field } => {
            collect_idents_from_expr(obj, out);
            out.insert(field.clone());
        }
        ExprKind::BinOp { left, right, .. } => {
            collect_idents_from_expr(left, out);
            collect_idents_from_expr(right, out);
        }
        ExprKind::UnaryOp { operand, .. } => {
            collect_idents_from_expr(operand, out);
        }
        ExprKind::Call { func, args, kwargs } => {
            collect_idents_from_expr(func, out);
            for a in args { collect_idents_from_expr(a, out); }
            for (_, v) in kwargs { collect_idents_from_expr(v, out); }
        }
        ExprKind::Index { obj, index } => {
            collect_idents_from_expr(obj, out);
            collect_idents_from_expr(index, out);
        }
        ExprKind::Lambda { body, .. } => {
            collect_idents_from_expr(body, out);
        }
        ExprKind::List(elts) | ExprKind::Tuple(elts) | ExprKind::Set(elts) => {
            for e in elts { collect_idents_from_expr(e, out); }
        }
        ExprKind::Dict(pairs) => {
            for (k, v) in pairs {
                collect_idents_from_expr(k, out);
                collect_idents_from_expr(v, out);
            }
        }
        ExprKind::ListComp { elt, generators } => {
            collect_idents_from_expr(elt, out);
            for g in generators {
                collect_idents_from_expr(&g.iter, out);
                for c in &g.conds { collect_idents_from_expr(c, out); }
            }
        }
        ExprKind::FString(parts) => {
            for p in parts {
                match p {
                    FStringPart::Expr(e) | FStringPart::ExprWithSpec(e, _) => collect_idents_from_expr(e, out),
                    _ => {}
                }
            }
        }
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            collect_idents_from_expr(cond, out);
            collect_idents_from_expr(then_expr, out);
            collect_idents_from_expr(else_expr, out);
        }
        ExprKind::Perform(e) | ExprKind::Await(e) | ExprKind::YieldFrom(e)
        | ExprKind::Starred(e) | ExprKind::Resume(e) => {
            collect_idents_from_expr(e, out);
        }
        ExprKind::Yield(Some(e)) => { collect_idents_from_expr(e, out); }
        ExprKind::Derivative { body, wrt } => {
            collect_idents_from_expr(body, out);
            collect_idents_from_expr(wrt, out);
        }
        ExprKind::Grad { func, wrt } => {
            collect_idents_from_expr(func, out);
            if let Some(w) = wrt { collect_idents_from_expr(w, out); }
        }
        ExprKind::Walrus { value, target } => {
            out.insert(target.clone());
            collect_idents_from_expr(value, out);
        }
        _ => {}
    }
}

fn collect_idents_from_stmts(stmts: &[Stmt], out: &mut HashSet<String>) {
    for stmt in stmts {
        collect_idents_from_stmt(stmt, out);
    }
}

fn collect_idents_from_stmt(stmt: &Stmt, out: &mut HashSet<String>) {
    match &stmt.kind {
        StmtKind::Assign { value, .. } => {
            collect_idents_from_expr(value, out);
        }
        StmtKind::Reassign { target, value } | StmtKind::AnnReassign { target, value, .. } => {
            collect_idents_from_expr(target, out);
            collect_idents_from_expr(value, out);
        }
        StmtKind::FunDef(fd) => {
            collect_idents_from_stmts(&fd.body, out);
        }
        StmtKind::ClassDef(cd) => {
            collect_idents_from_stmts(&cd.body, out);
            for b in &cd.bases { collect_idents_from_expr(b, out); }
        }
        StmtKind::Return(Some(e)) | StmtKind::Expr(e) => {
            collect_idents_from_expr(e, out);
        }
        StmtKind::For { iter, body, else_body, .. } => {
            collect_idents_from_expr(iter, out);
            collect_idents_from_stmts(body, out);
            if let Some(eb) = else_body {
                collect_idents_from_stmts(eb, out);
            }
        }
        StmtKind::While { cond, body, else_body } => {
            collect_idents_from_expr(cond, out);
            collect_idents_from_stmts(body, out);
            if let Some(eb) = else_body {
                collect_idents_from_stmts(eb, out);
            }
        }
        StmtKind::If { branches, else_body } | StmtKind::ComptimeIf { branches, else_body } => {
            for (c, b) in branches {
                collect_idents_from_expr(c, out);
                collect_idents_from_stmts(b, out);
            }
            if let Some(eb) = else_body {
                collect_idents_from_stmts(eb, out);
            }
        }
        StmtKind::With { context, body, .. } => {
            collect_idents_from_expr(context, out);
            collect_idents_from_stmts(body, out);
        }
        StmtKind::Decorated { inner, decorators } => {
            for d in decorators { collect_idents_from_expr(d, out); }
            collect_idents_from_stmt(inner, out);
        }
        _ => {}
    }
}

fn walk_type_annots(module: &Module, mut f: impl FnMut(&TypeAnnot)) {
    fn walk_annot(annot: &TypeAnnot, f: &mut impl FnMut(&TypeAnnot)) {
        f(annot);
        match &annot.kind {
            TypeAnnotKind::Subscript { args, .. } => {
                for a in args { walk_annot(a, f); }
            }
            TypeAnnotKind::Union(parts) => {
                for p in parts { walk_annot(p, f); }
            }
            TypeAnnotKind::Optional(inner) => { walk_annot(inner, f); }
            TypeAnnotKind::Callable { params, ret, .. } => {
                for p in params { walk_annot(p, f); }
                walk_annot(ret, f);
            }
            TypeAnnotKind::TypeList(items) => {
                for item in items { walk_annot(item, f); }
            }
            TypeAnnotKind::Unpack(inner) => {
                walk_annot(inner, f);
            }
            TypeAnnotKind::NatBinOp { left, right, .. } => {
                walk_annot(left, f);
                walk_annot(right, f);
            }
            _ => {}
        }
    }

    fn walk_stmts(stmts: &[Stmt], f: &mut impl FnMut(&TypeAnnot)) {
        for stmt in stmts {
            walk_stmt(stmt, f);
        }
    }

    fn walk_stmt(stmt: &Stmt, f: &mut impl FnMut(&TypeAnnot)) {
        match &stmt.kind {
            StmtKind::Assign { type_annot, .. } => {
                if let Some(ta) = type_annot { walk_annot(ta, f); }
            }
            StmtKind::AnnReassign { type_annot, .. } => walk_annot(type_annot, f),
            StmtKind::FunDef(fd) => {
                for p in &fd.params {
                    if let Some(ta) = &p.type_annot { walk_annot(ta, f); }
                }
                if let Some(rt) = &fd.return_type { walk_annot(rt, f); }
                walk_stmts(&fd.body, f);
            }
            StmtKind::ClassDef(cd) => {
                walk_stmts(&cd.body, f);
            }
            StmtKind::EffectDef(ed) => {
                for op in &ed.operations {
                    for p in &op.params {
                        if let Some(ta) = &p.type_annot { walk_annot(ta, f); }
                    }
                    if let Some(rt) = &op.return_type { walk_annot(rt, f); }
                }
            }
            StmtKind::For { body, .. } => { walk_stmts(body, f); }
            StmtKind::While { body, .. } => { walk_stmts(body, f); }
            StmtKind::If { branches, else_body } |
            StmtKind::ComptimeIf { branches, else_body } => {
                for (_, b) in branches { walk_stmts(b, f); }
                if let Some(eb) = else_body { walk_stmts(eb, f); }
            }
            StmtKind::With { body, .. } => { walk_stmts(body, f); }
            StmtKind::Decorated { inner, .. } => { walk_stmt(inner, f); }
            StmtKind::Rewrite(rw) => {
                for p in &rw.params {
                    if let Some(ta) = &p.type_annot { walk_annot(ta, f); }
                }
                walk_stmts(&rw.body, f);
            }
            _ => {}
        }
    }

    walk_stmts(&module.stmts, &mut f);
}

fn walk_exprs(module: &Module, mut f: impl FnMut(&Expr)) {
    fn walk_expr(expr: &Expr, f: &mut impl FnMut(&Expr)) {
        f(expr);
        match &expr.kind {
            ExprKind::Member { obj, .. } => { walk_expr(obj, f); }
            ExprKind::BinOp { left, right, .. } => {
                walk_expr(left, f);
                walk_expr(right, f);
            }
            ExprKind::UnaryOp { operand, .. } => { walk_expr(operand, f); }
            ExprKind::Call { func, args, kwargs } => {
                walk_expr(func, f);
                for a in args { walk_expr(a, f); }
                for (_, v) in kwargs { walk_expr(v, f); }
            }
            ExprKind::Index { obj, index } => {
                walk_expr(obj, f);
                walk_expr(index, f);
            }
            ExprKind::Lambda { body, .. } => { walk_expr(body, f); }
            ExprKind::List(elts) | ExprKind::Tuple(elts) | ExprKind::Set(elts) => {
                for e in elts { walk_expr(e, f); }
            }
            ExprKind::Dict(pairs) => {
                for (k, v) in pairs { walk_expr(k, f); walk_expr(v, f); }
            }
            ExprKind::ListComp { elt, generators } => {
                walk_expr(elt, f);
                for g in generators {
                    walk_expr(&g.iter, f);
                    for c in &g.conds { walk_expr(c, f); }
                }
            }
            ExprKind::FString(parts) => {
                for p in parts {
                    match p {
                        FStringPart::Expr(e) | FStringPart::ExprWithSpec(e, _) => walk_expr(e, f),
                        _ => {}
                    }
                }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                walk_expr(cond, f);
                walk_expr(then_expr, f);
                walk_expr(else_expr, f);
            }
            ExprKind::Perform(e) | ExprKind::Await(e) | ExprKind::YieldFrom(e)
            | ExprKind::Starred(e) | ExprKind::Resume(e) => { walk_expr(e, f); }
            ExprKind::Yield(Some(e)) => { walk_expr(e, f); }
            ExprKind::Derivative { body, wrt } => {
                walk_expr(body, f);
                walk_expr(wrt, f);
            }
            ExprKind::Grad { func, wrt } => {
                walk_expr(func, f);
                if let Some(w) = wrt { walk_expr(w, f); }
            }
            ExprKind::Walrus { value, .. } => { walk_expr(value, f); }
            _ => {}
        }
    }

    fn walk_stmts(stmts: &[Stmt], f: &mut impl FnMut(&Expr)) {
        for stmt in stmts { walk_stmt(stmt, f); }
    }

    fn walk_stmt(stmt: &Stmt, f: &mut impl FnMut(&Expr)) {
        match &stmt.kind {
            StmtKind::Assign { value, .. } => { walk_expr(value, f); }
            StmtKind::Reassign { target, value } | StmtKind::AnnReassign { target, value, .. } => {
                walk_expr(target, f);
                walk_expr(value, f);
            }
            StmtKind::FunDef(fd) => {
                for p in &fd.params {
                    if let Some(d) = &p.default { walk_expr(d, f); }
                }
                walk_stmts(&fd.body, f);
            }
            StmtKind::ClassDef(cd) => {
                for b in &cd.bases { walk_expr(b, f); }
                walk_stmts(&cd.body, f);
            }
            StmtKind::Return(Some(e)) | StmtKind::Expr(e) => { walk_expr(e, f); }
            StmtKind::For { iter, body, else_body, .. } => {
                walk_expr(iter, f);
                walk_stmts(body, f);
                if let Some(eb) = else_body {
                    walk_stmts(eb, f);
                }
            }
            StmtKind::While { cond, body, else_body } => {
                walk_expr(cond, f);
                walk_stmts(body, f);
                if let Some(eb) = else_body {
                    walk_stmts(eb, f);
                }
            }
            StmtKind::If { branches, else_body } |
            StmtKind::ComptimeIf { branches, else_body } => {
                for (c, b) in branches {
                    walk_expr(c, f);
                    walk_stmts(b, f);
                }
                if let Some(eb) = else_body { walk_stmts(eb, f); }
            }
            StmtKind::With { context, body, .. } => {
                walk_expr(context, f);
                walk_stmts(body, f);
            }
            StmtKind::Decorated { inner, decorators } => {
                for d in decorators { walk_expr(d, f); }
                walk_stmt(inner, f);
            }
            StmtKind::Rewrite(rw) => {
                for p in &rw.params {
                    if let Some(d) = &p.default { walk_expr(d, f); }
                }
                walk_stmts(&rw.body, f);
            }
            _ => {}
        }
    }

    walk_stmts(&module.stmts, &mut f);
}

// ── DX001: no-untyped-tensor ──

/// Warn on `Tensor` without dimension parameters in type annotations.
pub fn check_no_untyped_tensor(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();
    walk_type_annots(module, |annot| {
        if let TypeAnnotKind::Named(name) = &annot.kind {
            if name == "Tensor" {
                diags.push(LintDiagnostic {
                    rule: "DX001",
                    message: "bare `Tensor` without dimensions; use `Tensor[?, ?]` for unknown shape".into(),
                    span: annot.span,
                    severity: Severity::Warning,
                    fix: Some(Fix {
                        description: "add unknown dimensions".into(),
                        replacement: "Tensor[?, ?]".into(),
                        span: annot.span,
                    }),
                });
            }
        }
    });
    diags
}

// ── DX002: no-runtime-shape-check ──

/// Flag `assert x.shape == (...)` — prefer type annotations.
pub fn check_no_runtime_shape(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();

    fn check_stmts(stmts: &[Stmt], diags: &mut Vec<LintDiagnostic>) {
        for stmt in stmts {
            check_stmt(stmt, diags);
        }
    }

    fn check_stmt(stmt: &Stmt, diags: &mut Vec<LintDiagnostic>) {
        match &stmt.kind {
            // Look for expression statements that are assert calls
            StmtKind::Expr(expr) => {
                if is_shape_assert(expr) {
                    diags.push(LintDiagnostic {
                        rule: "DX002",
                        message: "runtime shape assertion; use type annotations `Tensor[m, n]` instead".into(),
                        span: expr.span,
                        severity: Severity::Warning,
                        fix: None,
                    });
                }
            }
            StmtKind::FunDef(fd) => check_stmts(&fd.body, diags),
            StmtKind::ClassDef(cd) => check_stmts(&cd.body, diags),
            StmtKind::For { body, .. } => check_stmts(body, diags),
            StmtKind::While { body, .. } => check_stmts(body, diags),
            StmtKind::If { branches, else_body } |
            StmtKind::ComptimeIf { branches, else_body } => {
                for (_, b) in branches { check_stmts(b, diags); }
                if let Some(eb) = else_body { check_stmts(eb, diags); }
            }
            StmtKind::With { body, .. } => check_stmts(body, diags),
            StmtKind::Decorated { inner, .. } => check_stmt(inner, diags),
            _ => {}
        }
    }

    /// Detect `assert <expr>.shape == <tuple>` pattern.
    fn is_shape_assert(expr: &Expr) -> bool {
        // assert is typically Call { func: Ident("assert"), args: [comparison] }
        // or it could be parsed as a special form.  In Python-style parsing,
        // `assert x.shape == (128, 784)` is a Call to "assert" with a BinOp(Eq).
        if let ExprKind::Call { func, args, .. } = &expr.kind {
            if let ExprKind::Ident(name) = &func.kind {
                if name == "assert" && !args.is_empty() {
                    return contains_shape_check(&args[0]);
                }
            }
        }
        // Also check bare BinOp in case assert is a statement form
        contains_shape_check(expr)
    }

    fn contains_shape_check(expr: &Expr) -> bool {
        if let ExprKind::BinOp { op: BinOp::Eq, left, .. } = &expr.kind {
            if let ExprKind::Member { field, .. } = &left.kind {
                return field == "shape";
            }
        }
        false
    }

    check_stmts(&module.stmts, &mut diags);
    diags
}

// ── DX003: unused-import ──

/// Detect imports that are never referenced in the code.
pub fn check_unused_import(module: &Module) -> Vec<LintDiagnostic> {
    // Collect all used identifiers
    let mut used = HashSet::new();
    collect_idents_from_stmts(&module.stmts, &mut used);

    let mut diags = Vec::new();

    for stmt in &module.stmts {
        if let StmtKind::Import(import) = &stmt.kind {
            match &import.kind {
                ImportKind::Module { path, alias } => {
                    let name = alias.as_ref()
                        .unwrap_or_else(|| path.last().unwrap());
                    if !used.contains(name) {
                        diags.push(LintDiagnostic {
                            rule: "DX003",
                            message: format!("unused import `{name}`"),
                            span: import.span,
                            severity: Severity::Warning,
                            fix: Some(Fix {
                                description: "remove unused import".into(),
                                replacement: String::new(),
                                span: import.span,
                            }),
                        });
                    }
                }
                ImportKind::From { names, .. } => {
                    for (name, alias) in names {
                        let used_name = alias.as_ref().unwrap_or(name);
                        if !used.contains(used_name) {
                            diags.push(LintDiagnostic {
                                rule: "DX003",
                                message: format!("unused import `{used_name}`"),
                                span: import.span,
                                severity: Severity::Warning,
                                fix: Some(Fix {
                                    description: format!("remove unused import `{used_name}`"),
                                    replacement: String::new(),
                                    span: import.span,
                                }),
                            });
                        }
                    }
                }
                ImportKind::Star { .. } => {
                    // Can't know what's used from star import — handled by DX005
                }
            }
        }
    }

    diags
}

// ── DX004: shadow-builtin ──

/// Warn when a variable shadows a Python builtin.
pub fn check_shadow_builtin(module: &Module) -> Vec<LintDiagnostic> {
    let builtins: HashSet<&str> = PYTHON_BUILTINS.iter().copied().collect();
    let mut diags = Vec::new();

    fn check_pattern(pat: &Pattern, builtins: &HashSet<&str>, diags: &mut Vec<LintDiagnostic>) {
        match pat {
            Pattern::Name(name, span) => {
                if builtins.contains(name.as_str()) {
                    diags.push(LintDiagnostic {
                        rule: "DX004",
                        message: format!("variable `{name}` shadows a Python builtin"),
                        span: *span,
                        severity: Severity::Warning,
                        fix: Some(Fix {
                            description: format!("rename `{name}` to `{name}_`"),
                            replacement: format!("{name}_"),
                            span: *span,
                        }),
                    });
                }
            }
            Pattern::Tuple(pats, _) => {
                for p in pats { check_pattern(p, builtins, diags); }
            }
            _ => {}
        }
    }

    fn check_stmts(stmts: &[Stmt], builtins: &HashSet<&str>, diags: &mut Vec<LintDiagnostic>) {
        for stmt in stmts {
            check_stmt(stmt, builtins, diags);
        }
    }

    fn check_stmt(stmt: &Stmt, builtins: &HashSet<&str>, diags: &mut Vec<LintDiagnostic>) {
        match &stmt.kind {
            StmtKind::Assign { target, .. } => {
                check_pattern(target, builtins, diags);
            }
            StmtKind::AnnReassign { .. } => {}
            StmtKind::FunDef(fd) => {
                if builtins.contains(fd.name.as_str()) {
                    diags.push(LintDiagnostic {
                        rule: "DX004",
                        message: format!("function `{}` shadows a Python builtin", fd.name),
                        span: fd.span,
                        severity: Severity::Warning,
                        fix: None,
                    });
                }
                for p in &fd.params {
                    if builtins.contains(p.name.as_str()) {
                        diags.push(LintDiagnostic {
                            rule: "DX004",
                            message: format!("parameter `{}` shadows a Python builtin", p.name),
                            span: p.span,
                            severity: Severity::Warning,
                            fix: None,
                        });
                    }
                }
                check_stmts(&fd.body, builtins, diags);
            }
            StmtKind::ClassDef(cd) => check_stmts(&cd.body, builtins, diags),
            StmtKind::For { target, body, .. } => {
                check_pattern(target, builtins, diags);
                check_stmts(body, builtins, diags);
            }
            StmtKind::While { body, .. } => check_stmts(body, builtins, diags),
            StmtKind::If { branches, else_body } |
            StmtKind::ComptimeIf { branches, else_body } => {
                for (_, b) in branches { check_stmts(b, builtins, diags); }
                if let Some(eb) = else_body { check_stmts(eb, builtins, diags); }
            }
            StmtKind::With { body, .. } => check_stmts(body, builtins, diags),
            StmtKind::Decorated { inner, .. } => check_stmt(inner, builtins, diags),
            _ => {}
        }
    }

    check_stmts(&module.stmts, &builtins, &mut diags);
    diags
}

// ── DX005: no-star-import ──

/// Flag `from module import *`.
pub fn check_no_star_import(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();
    for stmt in &module.stmts {
        if let StmtKind::Import(import) = &stmt.kind {
            if let ImportKind::Star { path } = &import.kind {
                let path_str = path.join(".");
                diags.push(LintDiagnostic {
                    rule: "DX005",
                    message: format!("wildcard import `from {path_str} import *`; import specific names instead"),
                    span: import.span,
                    severity: Severity::Warning,
                    fix: None,
                });
            }
        }
    }
    diags
}

// ── DX006: grad-non-differentiable ──

/// `d expr / d var` where var looks like an int/bool from its annotation.
pub fn check_grad_non_differentiable(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();

    // Collect variable type annotations at module level and in function bodies.
    let mut int_bool_vars = HashSet::new();

    fn collect_typed_vars(stmts: &[Stmt], vars: &mut HashSet<String>) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Assign { target, type_annot: Some(ta), .. } => {
                    if is_non_differentiable_type(ta) {
                        collect_names_from_pattern(target, vars);
                    }
                }
                StmtKind::FunDef(fd) => {
                    for p in &fd.params {
                        if let Some(ta) = &p.type_annot {
                            if is_non_differentiable_type(ta) {
                                vars.insert(p.name.clone());
                            }
                        }
                    }
                    collect_typed_vars(&fd.body, vars);
                }
                _ => {}
            }
        }
    }

    fn is_non_differentiable_type(ta: &TypeAnnot) -> bool {
        matches!(&ta.kind, TypeAnnotKind::Named(n) if n == "int" || n == "bool" || n == "str")
    }

    fn collect_names_from_pattern(pat: &Pattern, vars: &mut HashSet<String>) {
        match pat {
            Pattern::Name(n, _) => { vars.insert(n.clone()); }
            Pattern::Tuple(pats, _) => {
                for p in pats { collect_names_from_pattern(p, vars); }
            }
            _ => {}
        }
    }

    collect_typed_vars(&module.stmts, &mut int_bool_vars);

    // Walk all expressions looking for Derivative where wrt is a non-differentiable var
    walk_exprs(module, |expr| {
        if let ExprKind::Derivative { wrt, .. } = &expr.kind {
            if let ExprKind::Ident(name) = &wrt.kind {
                if int_bool_vars.contains(name) {
                    diags.push(LintDiagnostic {
                        rule: "DX006",
                        message: format!("differentiating with respect to `{name}` which has non-differentiable type"),
                        span: expr.span,
                        severity: Severity::Error,
                        fix: None,
                    });
                }
            }
        }
    });

    diags
}

// ── DX007: missing-return ──

/// Function with return type annotation but some paths don't return.
pub fn check_missing_return(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();

    fn check_stmts_for_funs(stmts: &[Stmt], diags: &mut Vec<LintDiagnostic>) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::FunDef(fd) => {
                    if fd.return_type.is_some() {
                        // Check if the return type is None — that's fine without return
                        let is_none_ret = matches!(
                            &fd.return_type,
                            Some(TypeAnnot { kind: TypeAnnotKind::Named(n), .. }) if n == "None"
                        );
                        if !is_none_ret && !all_paths_return(&fd.body) {
                            diags.push(LintDiagnostic {
                                rule: "DX007",
                                message: format!("function `{}` has return type but not all paths return a value", fd.name),
                                span: fd.span,
                                severity: Severity::Warning,
                                fix: None,
                            });
                        }
                    }
                    check_stmts_for_funs(&fd.body, diags);
                }
                StmtKind::ClassDef(cd) => check_stmts_for_funs(&cd.body, diags),
                StmtKind::For { body, .. } | StmtKind::While { body, .. } => {
                    check_stmts_for_funs(body, diags);
                }
                StmtKind::If { branches, else_body } |
                StmtKind::ComptimeIf { branches, else_body } => {
                    for (_, b) in branches { check_stmts_for_funs(b, diags); }
                    if let Some(eb) = else_body { check_stmts_for_funs(eb, diags); }
                }
                StmtKind::With { body, .. } => check_stmts_for_funs(body, diags),
                StmtKind::Decorated { inner, .. } => {
                    check_stmts_for_funs(std::slice::from_ref(inner.as_ref()), diags);
                }
                _ => {}
            }
        }
    }

    /// Check if all execution paths in a block end with a return.
    fn all_paths_return(stmts: &[Stmt]) -> bool {
        if stmts.is_empty() { return false; }
        let last = &stmts.last().unwrap().kind;
        match last {
            StmtKind::Return(_) => true,
            StmtKind::If { branches, else_body } => {
                if else_body.is_none() { return false; }
                let else_returns = all_paths_return(else_body.as_ref().unwrap());
                let all_branches = branches.iter().all(|(_, b)| all_paths_return(b));
                else_returns && all_branches
            }
            _ => false,
        }
    }

    check_stmts_for_funs(&module.stmts, &mut diags);
    diags
}

// ── DX008: unreachable-code ──

/// Code after `return` or `break` in a block.
pub fn check_unreachable_code(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();

    fn check_block(stmts: &[Stmt], diags: &mut Vec<LintDiagnostic>) {
        let mut found_terminal = false;
        for stmt in stmts {
            if found_terminal {
                diags.push(LintDiagnostic {
                    rule: "DX008",
                    message: "unreachable code after return/break/continue".into(),
                    span: stmt.span,
                    severity: Severity::Warning,
                    fix: None,
                });
                break; // Only report once per block
            }
            match &stmt.kind {
                StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue => {
                    found_terminal = true;
                }
                _ => {}
            }
            // Recurse into sub-blocks
            check_stmt_children(stmt, diags);
        }
    }

    fn check_stmt_children(stmt: &Stmt, diags: &mut Vec<LintDiagnostic>) {
        match &stmt.kind {
            StmtKind::FunDef(fd) => check_block(&fd.body, diags),
            StmtKind::ClassDef(cd) => check_block(&cd.body, diags),
            StmtKind::For { body, .. } | StmtKind::While { body, .. } => {
                check_block(body, diags);
            }
            StmtKind::If { branches, else_body } |
            StmtKind::ComptimeIf { branches, else_body } => {
                for (_, b) in branches { check_block(b, diags); }
                if let Some(eb) = else_body { check_block(eb, diags); }
            }
            StmtKind::With { body, .. } => check_block(body, diags),
            StmtKind::Decorated { inner, .. } => {
                check_stmt_children(inner, diags);
            }
            _ => {}
        }
    }

    check_block(&module.stmts, &mut diags);
    diags
}

// ── DX009: mutable-default ──

/// Mutable default argument: `def f(x=[])` or `def f(x={})`.
pub fn check_mutable_default(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();

    fn is_mutable_expr(expr: &Expr) -> bool {
        matches!(&expr.kind, ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_))
    }

    fn check_stmts(stmts: &[Stmt], diags: &mut Vec<LintDiagnostic>) {
        for stmt in stmts {
            check_stmt(stmt, diags);
        }
    }

    fn check_stmt(stmt: &Stmt, diags: &mut Vec<LintDiagnostic>) {
        match &stmt.kind {
            StmtKind::FunDef(fd) => {
                for p in &fd.params {
                    if let Some(default) = &p.default {
                        if is_mutable_expr(default) {
                            diags.push(LintDiagnostic {
                                rule: "DX009",
                                message: format!("mutable default argument for parameter `{}`; use `None` and assign inside function", p.name),
                                span: p.span,
                                severity: Severity::Warning,
                                fix: None,
                            });
                        }
                    }
                }
                check_stmts(&fd.body, diags);
            }
            StmtKind::ClassDef(cd) => check_stmts(&cd.body, diags),
            StmtKind::For { body, .. } | StmtKind::While { body, .. } => {
                check_stmts(body, diags);
            }
            StmtKind::If { branches, else_body } |
            StmtKind::ComptimeIf { branches, else_body } => {
                for (_, b) in branches { check_stmts(b, diags); }
                if let Some(eb) = else_body { check_stmts(eb, diags); }
            }
            StmtKind::With { body, .. } => check_stmts(body, diags),
            StmtKind::Decorated { inner, .. } => check_stmt(inner, diags),
            _ => {}
        }
    }

    check_stmts(&module.stmts, &mut diags);
    diags
}

// ── DX010: unused-variable ──

/// Variable assigned but never read (except `_`-prefixed names).
pub fn check_unused_variable(module: &Module) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();

    // We check at function scope level for better accuracy.
    fn check_scope(stmts: &[Stmt], diags: &mut Vec<LintDiagnostic>) {
        // Collect all assigned names in this scope
        let mut assigned: Vec<(String, Span)> = Vec::new();
        let mut used = HashSet::new();

        collect_assignments(stmts, &mut assigned);
        collect_idents_from_stmts(stmts, &mut used);

        for (name, span) in &assigned {
            if !name.starts_with('_') && !used.contains(name) {
                diags.push(LintDiagnostic {
                    rule: "DX010",
                    message: format!("variable `{name}` is assigned but never used"),
                    span: *span,
                    severity: Severity::Warning,
                    fix: None,
                });
            }
        }

        // Recurse into nested functions (NOT class bodies — fields are declarations, not unused vars)
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::FunDef(fd) => check_scope(&fd.body, diags),
                _ => {}
            }
        }
    }

    fn collect_assignments(stmts: &[Stmt], out: &mut Vec<(String, Span)>) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Assign { target, .. } => {
                    collect_pattern_names(target, out);
                }
                StmtKind::For { target, body, .. } => {
                    collect_pattern_names(target, out);
                    collect_assignments(body, out);
                }
                StmtKind::If { branches, else_body } |
                StmtKind::ComptimeIf { branches, else_body } => {
                    for (_, b) in branches { collect_assignments(b, out); }
                    if let Some(eb) = else_body { collect_assignments(eb, out); }
                }
                StmtKind::While { body, .. } | StmtKind::With { body, .. } => {
                    collect_assignments(body, out);
                }
                _ => {}
            }
        }
    }

    fn collect_pattern_names(pat: &Pattern, out: &mut Vec<(String, Span)>) {
        match pat {
            Pattern::Name(name, span) => out.push((name.clone(), *span)),
            Pattern::Tuple(pats, _) => {
                for p in pats { collect_pattern_names(p, out); }
            }
            _ => {}
        }
    }

    check_scope(&module.stmts, &mut diags);
    diags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_module(src: &str) -> Module {
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        dx_parser::Parser::new(tokens).parse_module()
    }

    fn lint_src(src: &str) -> Vec<LintDiagnostic> {
        let module = parse_module(src);
        crate::lint(&module).diagnostics
    }

    fn has_rule(diags: &[LintDiagnostic], rule: &str) -> bool {
        diags.iter().any(|d| d.rule == rule)
    }

    // ── DX001 ──

    #[test]
    fn test_no_untyped_tensor() {
        let diags = lint_src("x: Tensor = None");
        assert!(has_rule(&diags, "DX001"), "expected DX001 for bare Tensor");
    }

    #[test]
    fn test_untyped_tensor_ok() {
        let diags = lint_src("x: Tensor[128, 784] = None");
        assert!(!has_rule(&diags, "DX001"), "Tensor[128, 784] should not trigger DX001");
    }

    // ── DX003 ──

    #[test]
    fn test_unused_import() {
        let diags = lint_src("import os\nx = 5");
        assert!(has_rule(&diags, "DX003"), "expected DX003 for unused import `os`");
    }

    #[test]
    fn test_used_import() {
        let diags = lint_src("import os\nprint(os.path)");
        assert!(!has_rule(&diags, "DX003"), "os is used, should not trigger DX003");
    }

    // ── DX004 ──

    #[test]
    fn test_shadow_builtin() {
        let diags = lint_src("list = [1, 2, 3]");
        assert!(has_rule(&diags, "DX004"), "expected DX004 for shadowing `list`");
    }

    #[test]
    fn test_no_shadow() {
        let diags = lint_src("my_list = [1, 2, 3]");
        assert!(!has_rule(&diags, "DX004"), "my_list should not trigger DX004");
    }

    // ── DX005 ──

    #[test]
    fn test_star_import() {
        let diags = lint_src("from os import *");
        assert!(has_rule(&diags, "DX005"), "expected DX005 for star import");
    }

    #[test]
    fn test_no_star_import() {
        let diags = lint_src("from os import path");
        assert!(!has_rule(&diags, "DX005"), "named import should not trigger DX005");
    }

    // ── DX008 ──

    #[test]
    fn test_unreachable_code() {
        let src = "\
def f():
    return 1
    x = 2
";
        let diags = lint_src(src);
        assert!(has_rule(&diags, "DX008"), "expected DX008 for code after return");
    }

    #[test]
    fn test_reachable_code() {
        let src = "\
def f():
    x = 2
    return x
";
        let diags = lint_src(src);
        assert!(!has_rule(&diags, "DX008"), "all code reachable, no DX008");
    }

    // ── DX009 ──

    #[test]
    fn test_mutable_default() {
        let src = "def f(x=[]):\n    pass";
        let diags = lint_src(src);
        assert!(has_rule(&diags, "DX009"), "expected DX009 for mutable default `[]`");
    }

    #[test]
    fn test_immutable_default() {
        let src = "def f(x=None):\n    pass";
        let diags = lint_src(src);
        assert!(!has_rule(&diags, "DX009"), "None default should not trigger DX009");
    }

    // ── DX010 ──

    #[test]
    fn test_unused_variable() {
        let src = "\
def f():
    x = 5
    return 0
";
        let diags = lint_src(src);
        assert!(has_rule(&diags, "DX010"), "expected DX010 for unused variable `x`");
    }

    #[test]
    fn test_used_variable() {
        let src = "\
def f():
    x = 5
    return x
";
        let diags = lint_src(src);
        assert!(!has_rule(&diags, "DX010"), "x is used, should not trigger DX010");
    }

    #[test]
    fn test_underscore_prefix_ok() {
        let src = "\
def f():
    _x = 5
    return 0
";
        let diags = lint_src(src);
        assert!(!has_rule(&diags, "DX010"), "_x prefix should not trigger DX010");
    }
}
