//! Python emitter — transpiles UIR to valid Python 3 code.
//!
//! dx is a Python superset, so most constructs map 1:1. The dx-specific
//! extensions (effects, derivatives, value objects) are lowered to Python
//! idioms or library calls.
//!
//! Supports three dialects:
//! - Python (plain): dx extensions → dx_grad/dx_perform helpers
//! - PyTorch: classes → NamedTuple, d/d → torch.func.grad, np.* → torch.*
//! - JAX: classes → NamedTuple, d/d → jax.grad, np.* → jnp.*

use dx_ir::uir::*;
use crate::config::BackendConfig;

// ── Dialect ──

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    Python,
    PyTorch,
    Jax,
}

/// Emits Python source code from UIR.
pub struct PythonEmitter {
    out: String,
    indent: usize,
    dialect: Dialect,
    config: Option<BackendConfig>,
    /// Source-level `rewrite` bodies keyed by function name, collected at emit_module time.
    source_rewrites: HashMap<String, Vec<Stmt>>,
    /// When true, append `# dx:LINE` comments to significant emitted lines.
    source_map: bool,
    /// Original source text, needed for offset→line conversion when source_map is enabled.
    source: Option<String>,
    /// Monotonic counter for generating unique handler body names.
    handler_counter: usize,
    /// When true, `perform` expressions are emitted as `(yield ...)` instead of `dx_perform(...)`.
    in_effect_body: bool,
    /// Nesting depth of function definitions (0 = module level).
    fun_depth: usize,
    /// `@backward(name)` functions: maps target function name → backward FunDef body.
    smooth_backwards: HashMap<String, FunDef>,
    /// Names of functions decorated with `@smooth_primitive`.
    smooth_primitives: std::collections::HashSet<String>,
}

use std::collections::HashMap;

impl PythonEmitter {
    fn render_type_annot(&self, annot: &TypeAnnot) -> String {
        let mut emitter = PythonEmitter::with_dialect(self.dialect);
        emitter.emit_type_annot(annot);
        emitter.out
    }

    pub fn new() -> Self {
        Self { out: String::new(), indent: 0, dialect: Dialect::Python, config: None, source_rewrites: HashMap::new(), source_map: false, source: None, handler_counter: 0, in_effect_body: false, fun_depth: 0, smooth_backwards: HashMap::new(), smooth_primitives: std::collections::HashSet::new() }
    }

    pub fn with_dialect(dialect: Dialect) -> Self {
        Self { out: String::new(), indent: 0, dialect, config: None, source_rewrites: HashMap::new(), source_map: false, source: None, handler_counter: 0, in_effect_body: false, fun_depth: 0, smooth_backwards: HashMap::new(), smooth_primitives: std::collections::HashSet::new() }
    }

    /// Create an emitter driven by a TOML backend config.
    pub fn with_config(config: BackendConfig) -> Self {
        let dialect = match config.backend.name.as_str() {
            "pytorch" | "torch" | "mps" => Dialect::PyTorch,
            "jax" => Dialect::Jax,
            _ => Dialect::Python,
        };
        Self { out: String::new(), indent: 0, dialect, config: Some(config), source_rewrites: HashMap::new(), source_map: false, source: None, handler_counter: 0, in_effect_body: false, fun_depth: 0, smooth_backwards: HashMap::new(), smooth_primitives: std::collections::HashSet::new() }
    }

    /// Enable source map annotations: each significant emitted line gets a `# dx:LINE` comment.
    /// The `source` parameter is the original dx source text, needed for offset→line mapping.
    pub fn with_source_map(mut self, source: String) -> Self {
        self.source_map = true;
        self.source = Some(source);
        self
    }

    /// Emit a complete module, returning the Python source.
    pub fn emit_module(mut self, module: &Module) -> String {
        let target_name = self.target_name();

        // 1. Load external rules file (from TOML config)
        let rules_stmts = self.load_rules_file();

        // 2. Collect rewrites: external rules first, then source-level (source overrides)
        for stmt in rules_stmts.iter().chain(module.stmts.iter()) {
            if let StmtKind::Rewrite(rw) = &stmt.kind {
                if rw.target == target_name {
                    self.source_rewrites.insert(rw.func_name.clone(), rw.body.clone());
                }
            }
        }

        // 3. Collect @compile_transform(target=...) decorated functions
        for stmt in &module.stmts {
            if let StmtKind::Decorated { decorators, inner } = &stmt.kind {
                if let Some(ct_target) = Self::extract_compile_transform_target(decorators) {
                    if ct_target == target_name {
                        if let StmtKind::FunDef(fun) = &inner.kind {
                            self.source_rewrites.insert(fun.name.clone(), fun.body.clone());
                        }
                    }
                }
            }
        }

        self.emit_preamble(module);

        // Emit external comptime statements (top-level comptime if from rules file)
        for stmt in &rules_stmts {
            if let StmtKind::ComptimeIf { .. } = &stmt.kind {
                self.emit_stmt(stmt);
            }
        }

        // 4. Pre-scan: collect type class definitions and instances
        let mut tc_methods: HashMap<String, Vec<String>> = HashMap::new(); // class_name → [method_names]
        // (class_name, method_name) → Vec<(type_arg, FunDef)>
        let mut tc_instances: HashMap<(String, String), Vec<(String, FunDef)>> = HashMap::new();
        for stmt in &module.stmts {
            match &stmt.kind {
                StmtKind::TypeClassDef(tc) => {
                    let method_names: Vec<String> = tc.methods.iter().map(|m| m.name.clone()).collect();
                    tc_methods.insert(tc.name.clone(), method_names);
                }
                StmtKind::InstanceDef(inst) => {
                    for method in &inst.methods {
                        let key = (inst.class_name.clone(), method.name.clone());
                        tc_instances.entry(key).or_default()
                            .push((inst.type_arg.clone(), method.clone()));
                    }
                }
                _ => {}
            }
        }

        // Emit instance methods as mangled functions + dispatch functions
        if !tc_methods.is_empty() {
            self.emit_typeclass_dispatch(&tc_methods, &tc_instances);
        }

        // 5. Pre-scan: collect @smooth_primitive and @backward(name) decorated functions
        for stmt in &module.stmts {
            if let StmtKind::Decorated { decorators, inner } = &stmt.kind {
                if let StmtKind::FunDef(fun) = &inner.kind {
                    if Self::has_smooth_primitive_decorator(decorators) {
                        self.smooth_primitives.insert(fun.name.clone());
                    }
                    if let Some(target) = Self::extract_backward_target(decorators) {
                        self.smooth_backwards.insert(target, fun.clone());
                    }
                }
            }
        }

        for stmt in &module.stmts {
            self.emit_stmt(stmt);
        }
        self.out
    }

    /// Load and parse the external rules file specified in the TOML config.
    fn load_rules_file(&self) -> Vec<Stmt> {
        let rules_path = match self.config.as_ref().and_then(|c| c.backend.rules.as_ref()) {
            Some(path) => path.clone(),
            None => return Vec::new(),
        };

        let src = match std::fs::read_to_string(&rules_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("dx: warning: cannot read rules file {rules_path}: {e}");
                return Vec::new();
            }
        };

        let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        module.stmts
    }

    /// Extract the `target` kwarg value from a `@compile_transform(target="...")` decorator list.
    /// Returns `Some(target_string)` if found, `None` otherwise.
    fn extract_compile_transform_target(decorators: &[Expr]) -> Option<String> {
        for dec in decorators {
            if let ExprKind::Call { func, kwargs, .. } = &dec.kind {
                if let ExprKind::Ident(name) = &func.kind {
                    if name == "compile_transform" {
                        for (key, val) in kwargs {
                            if key == "target" {
                                if let ExprKind::Str(s) = &val.kind {
                                    return Some(s.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Check if decorator list contains `@smooth_primitive`.
    fn has_smooth_primitive_decorator(decorators: &[Expr]) -> bool {
        decorators.iter().any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "smooth_primitive"))
    }

    /// Extract target name from `@backward(name)` decorator.
    /// Returns `Some("my_relu")` for `@backward(my_relu)`.
    fn extract_backward_target(decorators: &[Expr]) -> Option<String> {
        for dec in decorators {
            if let ExprKind::Call { func, args, .. } = &dec.kind {
                if let ExprKind::Ident(name) = &func.kind {
                    if name == "backward" && args.len() == 1 {
                        if let ExprKind::Ident(target) = &args[0].kind {
                            return Some(target.clone());
                        }
                    }
                }
            }
        }
        None
    }

    /// The current target name (for matching `rewrite ... for <target>`).
    fn target_name(&self) -> String {
        self.config.as_ref()
            .map(|c| c.backend.name.clone())
            .unwrap_or_else(|| match self.dialect {
                Dialect::Python => "python".into(),
                Dialect::PyTorch => "pytorch".into(),
                Dialect::Jax => "jax".into(),
            })
    }

    // ── Preamble ──

    fn emit_preamble(&mut self, module: &Module) {
        if let Some(cfg) = &self.config {
            for line in &cfg.preamble.imports {
                self.out.push_str(line);
                self.out.push('\n');
            }
            if !cfg.preamble.imports.is_empty() {
                self.out.push('\n');
            }
            return;
        }
        // Check if module has value classes (need NamedTuple import)
        let has_value_class = module.stmts.iter().any(|s| {
            if let StmtKind::ClassDef(c) = &s.kind { Self::is_value_class(&c.body) } else { false }
        });
        let has_derivative = Self::module_uses_derivative(module);
        let has_effects = Self::module_uses_effects(module);
        match self.dialect {
            Dialect::Python => {
                if has_value_class {
                    self.out.push_str("from typing import NamedTuple\n\n");
                }
                if has_effects {
                    self.out.push_str("_UNHANDLED = object()\ndef dx_resume(value):\n    return value\n\n");
                }
                if has_derivative {
                    self.out.push_str(DX_AD_RUNTIME);
                    self.out.push('\n');
                }
            }
            Dialect::PyTorch => {
                self.out.push_str("import time\nimport torch\nimport torch.nn.functional as F\nfrom typing import NamedTuple\n\n");
            }
            Dialect::Jax => {
                self.out.push_str("import time\nimport jax\nimport jax.numpy as jnp\nfrom jax import grad, jit\nfrom typing import NamedTuple\nimport numpy as np\n\n");
            }
        }
    }

    /// Check whether any expression in the module uses `d expr / d var`.
    fn module_uses_derivative(module: &Module) -> bool {
        fn expr_has_deriv(e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Derivative { .. } | ExprKind::Grad { .. } => true,
                ExprKind::Call { func, args, kwargs } => {
                    expr_has_deriv(func)
                        || args.iter().any(expr_has_deriv)
                        || kwargs.iter().any(|(_, v)| expr_has_deriv(v))
                }
                ExprKind::BinOp { left, right, .. } => expr_has_deriv(left) || expr_has_deriv(right),
                ExprKind::UnaryOp { operand, .. } => expr_has_deriv(operand),
                ExprKind::Member { obj, .. } => expr_has_deriv(obj),
                ExprKind::Index { obj, index } => expr_has_deriv(obj) || expr_has_deriv(index),
                ExprKind::IfExpr { cond, then_expr, else_expr } => {
                    expr_has_deriv(cond) || expr_has_deriv(then_expr) || expr_has_deriv(else_expr)
                }
                ExprKind::Lambda { body, .. } => expr_has_deriv(body),
                ExprKind::List(elts) | ExprKind::Tuple(elts) | ExprKind::Set(elts) => {
                    elts.iter().any(expr_has_deriv)
                }
                ExprKind::ListComp { elt, .. } => expr_has_deriv(elt),
                ExprKind::DictComp { key, value, .. } => expr_has_deriv(key) || expr_has_deriv(value),
                ExprKind::FString(parts) => parts.iter().any(|p| match p {
                    FStringPart::Expr(e) | FStringPart::ExprWithSpec(e, _) => expr_has_deriv(e),
                    _ => false,
                }),
                ExprKind::Walrus { value, .. } => expr_has_deriv(value),
                ExprKind::Starred(inner) | ExprKind::Perform(inner) | ExprKind::Await(inner) => {
                    expr_has_deriv(inner)
                }
                ExprKind::Dict(pairs) => {
                    pairs.iter().any(|(k, v)| expr_has_deriv(k) || expr_has_deriv(v))
                }
                ExprKind::Yield(Some(e)) | ExprKind::YieldFrom(e) => expr_has_deriv(e),
                _ => false,
            }
        }
        fn stmt_has_deriv(s: &Stmt) -> bool {
            match &s.kind {
                StmtKind::Expr(e) => expr_has_deriv(e),
                StmtKind::Assign { value, .. } => expr_has_deriv(value),
                StmtKind::Reassign { value, .. } | StmtKind::AnnReassign { value, .. } => expr_has_deriv(value),
                StmtKind::Return(Some(e)) => expr_has_deriv(e),
                StmtKind::FunDef(f) => f.body.iter().any(stmt_has_deriv),
                StmtKind::ClassDef(c) => c.body.iter().any(stmt_has_deriv),
                StmtKind::If { branches, else_body } => {
                    branches.iter().any(|(cond, body)| {
                        expr_has_deriv(cond) || body.iter().any(stmt_has_deriv)
                    }) || else_body.as_ref().map_or(false, |b| b.iter().any(stmt_has_deriv))
                }
                StmtKind::For { body, else_body, .. } => {
                    body.iter().any(stmt_has_deriv)
                        || else_body.as_ref().is_some_and(|b| b.iter().any(stmt_has_deriv))
                }
                StmtKind::While { body, else_body, .. } => {
                    body.iter().any(stmt_has_deriv)
                        || else_body.as_ref().is_some_and(|b| b.iter().any(stmt_has_deriv))
                }
                StmtKind::With { body, .. } => body.iter().any(stmt_has_deriv),
                StmtKind::Decorated { decorators, inner } => {
                    decorators.iter().any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "smooth_primitive")) || stmt_has_deriv(inner)
                }
                _ => false,
            }
        }
        module.stmts.iter().any(stmt_has_deriv)
    }

    /// Check whether any statement in the module uses `with ... perform` (effect handlers).
    fn module_uses_effects(module: &Module) -> bool {
        fn stmt_has_effect(s: &Stmt) -> bool {
            match &s.kind {
                StmtKind::With { body, .. } => {
                    PythonEmitter::contains_perform(body) || body.iter().any(stmt_has_effect)
                }
                StmtKind::FunDef(f) => f.body.iter().any(stmt_has_effect),
                StmtKind::If { branches, else_body, .. } => {
                    branches.iter().any(|(_, b)| b.iter().any(stmt_has_effect))
                        || else_body.as_ref().map_or(false, |b| b.iter().any(stmt_has_effect))
                }
                StmtKind::For { body, else_body, .. } => {
                    body.iter().any(stmt_has_effect)
                        || else_body.as_ref().is_some_and(|b| b.iter().any(stmt_has_effect))
                }
                StmtKind::While { body, else_body, .. } => {
                    body.iter().any(stmt_has_effect)
                        || else_body.as_ref().is_some_and(|b| b.iter().any(stmt_has_effect))
                }
                _ => false,
            }
        }
        module.stmts.iter().any(stmt_has_effect)
    }

    // ── Indentation helpers ──

    fn write(&mut self, s: &str) {
        self.out.push_str(s);
    }

    fn writeln(&mut self, s: &str) {
        self.write_indent();
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    fn indent(&mut self) { self.indent += 1; }
    fn dedent(&mut self) { self.indent = self.indent.saturating_sub(1); }

    /// If source_map is enabled, replace the trailing newline of the last emitted line
    /// with a `  # dx:LINE` comment followed by a newline.
    fn annotate_span(&mut self, span: &dx_ir::Span) {
        if !self.source_map { return; }
        let line = match &self.source {
            Some(src) => offset_to_line(src, span.start),
            None => return,
        };
        // Find the last newline in `out` and insert the comment before it.
        if self.out.ends_with('\n') {
            self.out.pop(); // remove trailing \n
            self.out.push_str(&format!("  # dx:{line}\n"));
        }
    }

    // ── Helpers for member path extraction (np.random.randn → "np.random.randn") ──

    fn member_path(expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::Ident(name) => Some(name.clone()),
            ExprKind::Member { obj, field } => {
                let prefix = Self::member_path(obj)?;
                Some(format!("{}.{}", prefix, field))
            }
            _ => None,
        }
    }

    /// Try to rewrite a member expression (np.exp → torch.exp / jnp.exp).
    /// Returns the rewritten path string, or None to use default emission.
    fn try_rewrite_member(&self, obj: &Expr, field: &str) -> Option<String> {
        let base = Self::member_path(obj)?;
        let full = format!("{}.{}", base, field);

        // Config-driven rewrites take priority
        if let Some(cfg) = &self.config {
            return cfg.member_rewrites.get(&full).cloned();
        }

        match self.dialect {
            Dialect::PyTorch => match full.as_str() {
                "np.exp" => Some("torch.exp".into()),
                "np.log" => Some("torch.log".into()),
                "np.max" => Some("torch.max".into()),
                "np.sum" => Some("torch.sum".into()),
                "np.zeros" => Some("torch.zeros".into()),
                "np.argmax" => Some("torch.argmax".into()),
                "np.array" => Some("torch.tensor".into()),
                "np.random.seed" => Some("torch.manual_seed".into()),
                "np.random.randn" => Some("torch.randn".into()),
                "np.random.permutation" => Some("torch.randperm".into()),
                _ => None,
            },
            Dialect::Jax => match full.as_str() {
                "np.exp" => Some("jnp.exp".into()),
                "np.log" => Some("jnp.log".into()),
                "np.max" => Some("jnp.max".into()),
                "np.sum" => Some("jnp.sum".into()),
                "np.zeros" => Some("jnp.zeros".into()),
                "np.argmax" => Some("jnp.argmax".into()),
                "np.array" => Some("jnp.array".into()),
                _ => None,
            },
            Dialect::Python => None,
        }
    }

    /// Check if a call is to a dx builtin that needs expansion.
    fn get_builtin_name(func: &Expr) -> Option<&str> {
        if let ExprKind::Ident(name) = &func.kind {
            Some(name.as_str())
        } else {
            None
        }
    }

    /// Try to expand a builtin call. Returns true if expansion was emitted.
    fn try_emit_builtin_expansion(&mut self, func: &Expr) -> bool {
        let name = match Self::get_builtin_name(func) {
            Some(n) => n,
            None => return false,
        };

        // Config-driven expansions
        if let Some(cfg) = &self.config {
            if let Some(expansion) = cfg.builtin_expansions.get(name) {
                let comment = expansion.comment.clone();
                let lines: Vec<String> = expansion.lines.clone();
                if !comment.is_empty() {
                    self.writeln(&format!("# ── {} ──", comment));
                }
                for line in &lines {
                    self.writeln(line);
                }
                return true;
            }
            return false;
        }

        // Legacy hardcoded expansions
        match name {
            "load_mnist" => {
                match self.dialect {
                    Dialect::PyTorch => {
                        self.writeln("# ── MNIST data loading (expanded from load_mnist()) ──");
                        self.writeln("from torchvision import datasets, transforms as _transforms");
                        self.writeln("_train_ds = datasets.MNIST(\"./data\", train=True, download=True, transform=_transforms.ToTensor())");
                        self.writeln("_test_ds = datasets.MNIST(\"./data\", train=False, download=True, transform=_transforms.ToTensor())");
                        self.writeln("train_images = _train_ds.data.float().reshape(-1, 784) / 255.0");
                        self.writeln("train_labels = _train_ds.targets");
                        self.writeln("test_images = _test_ds.data.float().reshape(-1, 784) / 255.0");
                        self.writeln("test_labels = _test_ds.targets");
                    }
                    Dialect::Jax => {
                        self.writeln("# ── MNIST data loading (expanded from load_mnist()) ──");
                        self.writeln("from torchvision import datasets as _datasets");
                        self.writeln("_train_ds = _datasets.MNIST(\"./data\", train=True, download=True)");
                        self.writeln("_test_ds = _datasets.MNIST(\"./data\", train=False, download=True)");
                        self.writeln("train_images = jnp.array(_train_ds.data.numpy().reshape(-1, 784).astype(np.float32) / 255.0)");
                        self.writeln("train_labels = jnp.array(_train_ds.targets.numpy())");
                        self.writeln("test_images = jnp.array(_test_ds.data.numpy().reshape(-1, 784).astype(np.float32) / 255.0)");
                        self.writeln("test_labels = jnp.array(_test_ds.targets.numpy())");
                    }
                    Dialect::Python => {
                        self.writeln("# ── MNIST data loading (expanded from load_mnist()) ──");
                        self.writeln("import gzip, struct, os as _os");
                        self.writeln("def _load_idx_images(path):");
                        self.writeln("    with gzip.open(path, 'rb') as f:");
                        self.writeln("        magic, n, rows, cols = struct.unpack('>4I', f.read(16))");
                        self.writeln("        return np.frombuffer(f.read(), dtype=np.uint8).reshape(n, rows * cols).astype(np.float64) / 255.0");
                        self.writeln("def _load_idx_labels(path):");
                        self.writeln("    with gzip.open(path, 'rb') as f:");
                        self.writeln("        magic, n = struct.unpack('>2I', f.read(8))");
                        self.writeln("        return np.frombuffer(f.read(), dtype=np.uint8).astype(np.int64)");
                        self.writeln("_mnist_dir = None");
                        self.writeln("for _d in [_os.path.join('data', 'mnist'), _os.path.join(_os.path.dirname(_os.path.abspath(__file__)), '..', 'data', 'mnist'), _os.path.expanduser('~/dx-lang/data/mnist')]:");
                        self.writeln("    if _os.path.isdir(_d):");
                        self.writeln("        _mnist_dir = _d");
                        self.writeln("        break");
                        self.writeln("if _mnist_dir is None:");
                        self.writeln("    raise FileNotFoundError('MNIST data not found — expected in data/mnist/ (gz files)')");

                        self.writeln("train_images = _load_idx_images(_os.path.join(_mnist_dir, 'train-images-idx3-ubyte.gz'))");
                        self.writeln("train_labels = _load_idx_labels(_os.path.join(_mnist_dir, 'train-labels-idx1-ubyte.gz'))");
                        self.writeln("test_images = _load_idx_images(_os.path.join(_mnist_dir, 't10k-images-idx3-ubyte.gz'))");
                        self.writeln("test_labels = _load_idx_labels(_os.path.join(_mnist_dir, 't10k-labels-idx1-ubyte.gz'))");
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Check if a Call result should be wrapped.
    /// Config-driven: checks call_wrapping.patterns.
    /// Fallback: JAX wraps np.random.* in jnp.array().
    fn should_wrap_call(&self, func: &Expr) -> Option<String> {
        let path = Self::member_path(func)?;

        if let Some(cfg) = &self.config {
            if cfg.should_wrap_call(&path) {
                return Some(cfg.call_wrapping.wrapper.clone());
            }
            return None;
        }

        // Legacy hardcoded behavior
        if self.dialect != Dialect::Jax { return None; }
        if matches!(path.as_str(),
            "np.random.randn" | "np.random.rand" | "np.random.normal" |
            "np.random.uniform" | "np.random.randint"
        ) {
            Some("jnp.array".into())
        } else {
            None
        }
    }

    /// Check if a class body consists only of typed field assignments (value class pattern).
    fn is_value_class(body: &[Stmt]) -> bool {
        !body.is_empty() && body.iter().all(|s| {
            matches!(&s.kind, StmtKind::Assign { type_annot: Some(_), .. })
        })
    }

    // ── Effect helpers ──

    /// Walk a slice of statements and return true if any contains a `Perform` expression.
    fn contains_perform(stmts: &[Stmt]) -> bool {
        stmts.iter().any(|s| Self::stmt_contains_perform(s))
    }

    fn stmt_contains_perform(stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Expr(e) | StmtKind::Return(Some(e)) => Self::expr_contains_perform(e),
            StmtKind::Assign { value, .. } => Self::expr_contains_perform(value),
            StmtKind::Reassign { target, value } => {
                Self::expr_contains_perform(target) || Self::expr_contains_perform(value)
            }
            StmtKind::AnnReassign { target, value, .. } => {
                Self::expr_contains_perform(target) || Self::expr_contains_perform(value)
            }
            StmtKind::For { iter, body, else_body, .. } => {
                Self::expr_contains_perform(iter)
                    || Self::contains_perform(body)
                    || else_body.as_ref().is_some_and(|b| Self::contains_perform(b))
            }
            StmtKind::While { cond, body, else_body } => {
                Self::expr_contains_perform(cond)
                    || Self::contains_perform(body)
                    || else_body.as_ref().is_some_and(|b| Self::contains_perform(b))
            }
            StmtKind::If { branches, else_body } => {
                branches.iter().any(|(c, b)| Self::expr_contains_perform(c) || Self::contains_perform(b))
                    || else_body.as_ref().map_or(false, |b| Self::contains_perform(b))
            }
            StmtKind::With { context, body, .. } => {
                Self::expr_contains_perform(context) || Self::contains_perform(body)
            }
            StmtKind::FunDef(f) => Self::contains_perform(&f.body),
            StmtKind::Decorated { inner, .. } => Self::stmt_contains_perform(inner),
            _ => false,
        }
    }

    fn expr_contains_perform(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Perform(_) => true,
            ExprKind::BinOp { left, right, .. } => {
                Self::expr_contains_perform(left) || Self::expr_contains_perform(right)
            }
            ExprKind::UnaryOp { operand, .. } => Self::expr_contains_perform(operand),
            ExprKind::Call { func, args, kwargs } => {
                Self::expr_contains_perform(func)
                    || args.iter().any(|a| Self::expr_contains_perform(a))
                    || kwargs.iter().any(|(_, v)| Self::expr_contains_perform(v))
            }
            ExprKind::Index { obj, index } => {
                Self::expr_contains_perform(obj) || Self::expr_contains_perform(index)
            }
            ExprKind::Member { obj, .. } => Self::expr_contains_perform(obj),
            ExprKind::Lambda { body, .. } => Self::expr_contains_perform(body),
            ExprKind::List(elts) | ExprKind::Tuple(elts) | ExprKind::Set(elts) => {
                elts.iter().any(|e| Self::expr_contains_perform(e))
            }
            ExprKind::Dict(pairs) => {
                pairs.iter().any(|(k, v)| Self::expr_contains_perform(k) || Self::expr_contains_perform(v))
            }
            ExprKind::DictComp { key, value, generators } => {
                Self::expr_contains_perform(key)
                    || Self::expr_contains_perform(value)
                    || generators.iter().any(|g| {
                        Self::expr_contains_perform(&g.iter)
                            || g.conds.iter().any(|c| Self::expr_contains_perform(c))
                    })
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                Self::expr_contains_perform(cond)
                    || Self::expr_contains_perform(then_expr)
                    || Self::expr_contains_perform(else_expr)
            }
            ExprKind::ListComp { elt, generators } => {
                Self::expr_contains_perform(elt)
                    || generators.iter().any(|g| {
                        Self::expr_contains_perform(&g.iter)
                            || g.conds.iter().any(|c| Self::expr_contains_perform(c))
                    })
            }
            ExprKind::Resume(inner) | ExprKind::Await(inner)
            | ExprKind::YieldFrom(inner) | ExprKind::Starred(inner) => {
                Self::expr_contains_perform(inner)
            }
            ExprKind::Yield(Some(inner)) => Self::expr_contains_perform(inner),
            ExprKind::FString(parts) => {
                parts.iter().any(|p| match p {
                    FStringPart::Expr(e) | FStringPart::ExprWithSpec(e, _) => Self::expr_contains_perform(e),
                    _ => false,
                })
            }
            ExprKind::Walrus { value, .. } => Self::expr_contains_perform(value),
            ExprKind::Derivative { body, wrt } => {
                Self::expr_contains_perform(body) || Self::expr_contains_perform(wrt)
            }
            ExprKind::Grad { func, wrt } => {
                Self::expr_contains_perform(func)
                    || wrt.as_ref().map_or(false, |w| Self::expr_contains_perform(w))
            }
            _ => false,
        }
    }

    /// Extract the effect label from a Perform expression.
    /// `perform IO.read(path)` → the inner is `Call { func: Member { obj: Ident("IO"), field: "read" }, args }`,
    /// so the label is `"IO.read"`.
    fn extract_effect_label(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Call { func, .. } => {
                Self::member_path(func).unwrap_or_else(|| "effect".into())
            }
            _ => Self::member_path(expr).unwrap_or_else(|| "effect".into()),
        }
    }

    // ── Statements ──

    fn emit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Assign { target, type_annot, value } => {
                // Intercept builtin expansions (e.g. load_mnist())
                if let ExprKind::Call { func, .. } = &value.kind {
                    if self.try_emit_builtin_expansion(func) {
                        return;
                    }
                }

                if let (Pattern::Name(name, _), Some(TypeAnnot { kind, .. })) = (target, type_annot) {
                    let maybe_type_params = match kind {
                        TypeAnnotKind::Named(tag) if tag == "__TypeStatement" => Some(vec![]),
                        TypeAnnotKind::Subscript { name: tag, args } if tag == "__TypeStatement" => Some(
                            args.iter()
                                .map(|arg| match &arg.kind {
                                    TypeAnnotKind::Named(name) => name.clone(),
                                    TypeAnnotKind::Subscript { name, args } if name == "__TypeParam" && args.len() == 2 => {
                                        let param_name = match &args[0].kind {
                                            TypeAnnotKind::Named(name) => name.clone(),
                                            _ => String::new(),
                                        };
                                        let bound = self.render_type_annot(&args[1]);
                                        format!("{param_name}: {bound}")
                                    }
                                    _ => String::new(),
                                })
                                .collect::<Vec<_>>(),
                        ),
                        _ => None,
                    };
                    if let Some(type_params) = maybe_type_params {
                        self.write_indent();
                        self.write("type ");
                        self.write(name);
                        if !type_params.is_empty() {
                            self.write("[");
                            self.write(&type_params.join(", "));
                            self.write("]");
                        }
                        self.write(" = ");
                        self.emit_expr(value);
                        self.write("\n");
                        self.annotate_span(&stmt.span);
                        return;
                    }
                }

                self.write_indent();
                self.emit_pattern(target);
                if let Some(annot) = type_annot {
                    self.write(": ");
                    self.emit_type_annot(annot);
                    self.write(" = ");
                } else {
                    self.write(" = ");
                }
                self.emit_expr(value);
                self.write("\n");
                self.annotate_span(&stmt.span);
            }
            StmtKind::Reassign { target, value } => {
                // Intercept builtin expansions (e.g. load_mnist())
                if let ExprKind::Call { func, .. } = &value.kind {
                    if self.try_emit_builtin_expansion(func) {
                        return;
                    }
                }

                self.write_indent();
                self.emit_expr(target);
                self.write(" = ");
                self.emit_expr(value);
                self.write("\n");
                self.annotate_span(&stmt.span);
            }
            StmtKind::AnnReassign { target, type_annot, value } => {
                self.write_indent();
                self.emit_expr(target);
                self.write(": ");
                self.emit_type_annot(type_annot);
                self.write(" = ");
                self.emit_expr(value);
                self.write("\n");
                self.annotate_span(&stmt.span);
            }
            StmtKind::FunDef(fun) => {
                self.emit_fundef(fun);
                // JIT wrapping (config-driven or legacy)
                if let Some(cfg) = &self.config {
                    if let Some(line) = cfg.jit_wrap(&fun.name) {
                        self.writeln(&line);
                    }
                } else if self.dialect == Dialect::Jax && fun.name == "train_step" {
                    self.writeln("train_step = jit(train_step)");
                }
            }
            StmtKind::ClassDef(class) => self.emit_classdef(class),
            StmtKind::EffectDef(effect) => self.emit_effectdef(effect),
            StmtKind::TypeClassDef(_) => { /* emitted via emit_module pre-scan */ }
            StmtKind::InstanceDef(_) => { /* emitted via emit_module pre-scan */ }
            StmtKind::Return(expr) => {
                self.write_indent();
                if let Some(e) = expr {
                    self.write("return ");
                    self.emit_expr(e);
                } else {
                    self.write("return");
                }
                self.write("\n");
                self.annotate_span(&stmt.span);
            }
            StmtKind::Expr(expr) => {
                self.write_indent();
                self.emit_expr(expr);
                self.write("\n");
                self.annotate_span(&stmt.span);
            }
            StmtKind::For { target, iter, body, else_body, is_async } => {
                self.write_indent();
                if *is_async { self.write("async "); }
                self.write("for ");
                self.emit_pattern(target);
                self.write(" in ");
                self.emit_expr(iter);
                self.write(":\n");
                self.annotate_span(&stmt.span);
                self.indent();
                self.emit_body(body);
                self.dedent();
                if let Some(else_body) = else_body {
                    self.write_indent();
                    self.write("else:\n");
                    self.indent();
                    self.emit_body(else_body);
                    self.dedent();
                }
            }
            StmtKind::While { cond, body, else_body } => {
                self.write_indent();
                self.write("while ");
                self.emit_expr(cond);
                self.write(":\n");
                self.annotate_span(&stmt.span);
                self.indent();
                self.emit_body(body);
                self.dedent();
                if let Some(else_body) = else_body {
                    self.write_indent();
                    self.write("else:\n");
                    self.indent();
                    self.emit_body(else_body);
                    self.dedent();
                }
            }
            StmtKind::If { branches, else_body } => {
                for (i, (cond, body)) in branches.iter().enumerate() {
                    self.write_indent();
                    if i == 0 {
                        self.write("if ");
                    } else {
                        self.write("elif ");
                    }
                    self.emit_expr(cond);
                    self.write(":\n");
                    self.indent();
                    self.emit_body(body);
                    self.dedent();
                }
                if let Some(body) = else_body {
                    self.writeln("else:");
                    self.indent();
                    self.emit_body(body);
                    self.dedent();
                }
            }
            StmtKind::With { context, name, body, multi, is_async } => {
                if *multi && Self::contains_perform(body) {
                    self.emit_with_effect_handler_cps(context, body, &stmt.span);
                } else if Self::contains_perform(body) {
                    let handler_name = match name {
                        Some(Pattern::Name(name, _)) => Some(name.as_str()),
                        _ => None,
                    };
                    self.emit_with_effect_handler(context, handler_name, body, &stmt.span);
                } else {
                    self.write_indent();
                    if *is_async { self.write("async "); }
                    self.write("with ");
                    self.emit_expr(context);
                    if let Some(n) = name {
                        self.write(" as ");
                        self.emit_pattern(n);
                    }
                    self.write(":\n");
                    self.indent();
                    self.emit_body(body);
                    self.dedent();
                }
            }
            StmtKind::Import(import) => self.emit_import(import),
            StmtKind::Pass => self.writeln("pass"),
            StmtKind::Break => self.writeln("break"),
            StmtKind::Continue => self.writeln("continue"),
            StmtKind::Decorated { decorators, inner } => {
                // @compile_transform(target="...") — skip entirely; the matching one
                // was already collected into source_rewrites during emit_module.
                if Self::extract_compile_transform_target(decorators).is_some() {
                    return;
                }
                // @smooth_primitive — emit tape-aware wrapper
                if Self::has_smooth_primitive_decorator(decorators) {
                    if let StmtKind::FunDef(fun) = &inner.kind {
                        self.emit_smooth_primitive(fun);
                        return;
                    }
                }
                // @backward(name) — skip (already collected; paired with @smooth_primitive)
                if Self::extract_backward_target(decorators).is_some() {
                    return;
                }
                for dec in decorators {
                    self.write_indent();
                    self.write("@");
                    self.emit_expr(dec);
                    self.write("\n");
                }
                self.emit_stmt(inner);
            }
            StmtKind::Rewrite(_) => { /* handled at emit_fundef time */ }
            StmtKind::ComptimeIf { branches, else_body } => {
                self.emit_comptime_if(branches, else_body);
            }
            StmtKind::Match { subject, arms } => {
                self.write_indent();
                self.write("match ");
                self.emit_expr(subject);
                self.writeln(":");
                self.indent += 1;
                for arm in arms {
                    self.write_indent();
                    self.write("case ");
                    self.emit_expr(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.write(" if ");
                        self.emit_expr(guard);
                    }
                    self.writeln(":");
                    self.indent += 1;
                    self.emit_body(&arm.body);
                    self.indent -= 1;
                }
                self.indent -= 1;
            }

            StmtKind::Try { try_body, except_handlers, else_body, finally_body } => {
                self.writeln("try:");
                self.indent();
                self.emit_body(try_body);
                self.dedent();
                for handler in except_handlers {
                    self.write_indent();
                    self.out.push_str("except");
                    if let Some(exc_type) = &handler.exception_type {
                        self.out.push(' ');
                        self.emit_expr(exc_type);
                    }
                    if let Some(name) = &handler.name {
                        self.out.push_str(" as ");
                        self.out.push_str(name);
                    }
                    self.out.push_str(":\n");
                    self.indent();
                    self.emit_body(&handler.body);
                    self.dedent();
                }
                if let Some(body) = else_body {
                    self.writeln("else:");
                    self.indent();
                    self.emit_body(body);
                    self.dedent();
                }
                if let Some(body) = finally_body {
                    self.writeln("finally:");
                    self.indent();
                    self.emit_body(body);
                    self.dedent();
                }
            }

            StmtKind::Raise { exception, cause } => {
                self.write_indent();
                self.out.push_str("raise");
                if let Some(exc) = exception {
                    self.out.push(' ');
                    self.emit_expr(exc);
                    if let Some(c) = cause {
                        self.out.push_str(" from ");
                        self.emit_expr(c);
                    }
                }
                self.out.push('\n');
            }

            StmtKind::Global(names) => {
                self.writeln(&format!("global {}", names.join(", ")));
            }
            StmtKind::Nonlocal(names) => {
                self.writeln(&format!("nonlocal {}", names.join(", ")));
            }
            StmtKind::Delete(targets) => {
                self.write_indent();
                self.out.push_str("del ");
                for (i, t) in targets.iter().enumerate() {
                    if i > 0 { self.out.push_str(", "); }
                    self.emit_expr(t);
                }
                self.out.push('\n');
            }
            StmtKind::Assert { test, msg } => {
                self.write_indent();
                self.out.push_str("assert ");
                self.emit_expr(test);
                if let Some(m) = msg {
                    self.out.push_str(", ");
                    self.emit_expr(m);
                }
                self.out.push('\n');
            }
        }
    }

    /// Evaluate a comptime if/elif/else chain: emit only the matching branch.
    fn emit_comptime_if(&mut self, branches: &[(Expr, Vec<Stmt>)], else_body: &Option<Vec<Stmt>>) {
        for (cond, body) in branches {
            if self.eval_comptime_cond(cond) {
                self.emit_body(body);
                return;
            }
        }
        if let Some(body) = else_body {
            self.emit_body(body);
        }
    }

    /// Evaluate a compile-time condition. Supports:
    /// - `TARGET == "string"` / `TARGET != "string"`
    fn eval_comptime_cond(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::BinOp { op, left, right } => {
                let lhs = self.eval_comptime_value(left);
                let rhs = self.eval_comptime_value(right);
                match op {
                    BinOp::Eq => lhs == rhs,
                    BinOp::NotEq => lhs != rhs,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Evaluate a compile-time value. Supports:
    /// - `TARGET` → current target name
    /// - string literals
    fn eval_comptime_value(&self, expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Ident(name) if name == "TARGET" => self.target_name(),
            ExprKind::Str(s) => s.clone(),
            _ => String::new(),
        }
    }

    /// Emit a `with Handler(): body` where the body contains `perform` expressions.
    ///
    /// Generates a generator-based effect runner:
    /// ```python
    /// def _effect_body_0():
    ///     x = (yield ('IO.read', path))
    ///     ...
    ///
    /// _gen_0 = _effect_body_0()
    /// _handler_0 = SomeHandler()
    /// try:
    ///     _req_0 = next(_gen_0)
    ///     while True:
    ///         _res_0 = _handler_0.handle(_req_0)
    ///         _req_0 = _gen_0.send(_res_0)
    /// except StopIteration as _e_0:
    ///     _result_0 = _e_0.value
    /// ```
    /// Collect variable names assigned in a list of statements (shallow — not inside nested functions).
    fn collect_assigned_vars(stmts: &[Stmt]) -> Vec<String> {
        let mut vars = Vec::new();
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Assign { target, .. } => {
                    if let Pattern::Name(name, _) = target {
                        if !vars.contains(name) {
                            vars.push(name.clone());
                        }
                    }
                }
                StmtKind::Reassign { target, .. } | StmtKind::AnnReassign { target, .. } => {
                    if let ExprKind::Ident(name) = &target.kind {
                        if !vars.contains(name) {
                            vars.push(name.clone());
                        }
                    }
                }
                StmtKind::For { target, body, else_body, .. } => {
                    if let Pattern::Name(name, _) = target {
                        if !vars.contains(name) {
                            vars.push(name.clone());
                        }
                    }
                    let inner = Self::collect_assigned_vars(body);
                    for v in inner {
                        if !vars.contains(&v) { vars.push(v); }
                    }
                    if let Some(else_body) = else_body {
                        let inner = Self::collect_assigned_vars(else_body);
                        for v in inner {
                            if !vars.contains(&v) { vars.push(v); }
                        }
                    }
                }
                StmtKind::If { branches, else_body, .. } => {
                    for (_, b) in branches {
                        let inner = Self::collect_assigned_vars(b);
                        for v in inner {
                            if !vars.contains(&v) { vars.push(v); }
                        }
                    }
                    if let Some(eb) = else_body {
                        let inner = Self::collect_assigned_vars(eb);
                        for v in inner {
                            if !vars.contains(&v) { vars.push(v); }
                        }
                    }
                }
                StmtKind::While { body, else_body, .. } => {
                    let inner = Self::collect_assigned_vars(body);
                    for v in inner {
                        if !vars.contains(&v) { vars.push(v); }
                    }
                    if let Some(else_body) = else_body {
                        let inner = Self::collect_assigned_vars(else_body);
                        for v in inner {
                            if !vars.contains(&v) { vars.push(v); }
                        }
                    }
                }
                _ => {}
            }
        }
        vars
    }

    fn emit_with_effect_handler(&mut self, context: &Expr, name: Option<&str>, body: &[Stmt], span: &dx_ir::Span) {
        let id = self.handler_counter;
        self.handler_counter += 1;

        let body_fn = format!("_effect_body_{id}");
        let gen_var = format!("_gen_{id}");
        let handler_var = format!("_handler_{id}");
        let req_var = format!("_req_{id}");
        let res_var = format!("_res_{id}");
        let exc_var = format!("_e_{id}");
        let result_var = name.map(|n| n.to_string()).unwrap_or_else(|| format!("_result_{id}"));

        // Collect variables assigned in the body so they can be shared with enclosing scope
        let assigned = Self::collect_assigned_vars(body);

        // 0. Pre-declare assigned variables so they exist in the enclosing scope
        for var in &assigned {
            self.writeln(&format!("{var} = None"));
        }

        // 1. Emit the generator function wrapping the body
        self.writeln(&format!("def {body_fn}():"));
        self.indent();
        // Emit nonlocal/global declarations so assigned variables are shared with enclosing scope
        if !assigned.is_empty() {
            let kw = if self.fun_depth == 0 { "global" } else { "nonlocal" };
            self.writeln(&format!("{kw} {}", assigned.join(", ")));
        }
        let prev_in_effect = self.in_effect_body;
        self.in_effect_body = true;
        self.emit_body(body);
        self.in_effect_body = prev_in_effect;
        self.dedent();

        // 2. Create the generator and the handler instance
        self.write_indent();
        self.write(&format!("{gen_var} = {body_fn}()\n"));
        self.write_indent();
        self.write(&format!("{handler_var} = "));
        self.emit_expr(context);
        self.write("\n");

        // 3. Emit the runner loop
        self.writeln("try:");
        self.indent();
        self.writeln(&format!("{req_var} = next({gen_var})"));
        self.writeln("while True:");
        self.indent();
        self.writeln(&format!("{res_var} = {handler_var}.handle({req_var})"));
        if self.in_effect_body {
            // Nested handler: forward unhandled operations to outer handler via yield
            self.writeln(&format!("if {res_var} is _UNHANDLED:"));
            self.indent();
            self.writeln(&format!("{res_var} = (yield {req_var})"));
            self.dedent();
        }
        self.writeln(&format!("{req_var} = {gen_var}.send({res_var})"));
        self.dedent();
        self.dedent();
        self.writeln(&format!("except StopIteration as {exc_var}:"));
        self.indent();
        self.writeln(&format!("{result_var} = {exc_var}.value"));
        self.dedent();
        self.annotate_span(span);
    }

    /// Emit a `with multi handler(): body` using CPS transformation.
    ///
    /// Each `perform` splits the remaining body into a continuation function.
    /// The handler receives `(request_tuple, continuation)` and can call
    /// the continuation zero, one, or many times (multi-shot).
    ///
    /// ```python
    /// _handler_0 = Amb()
    /// def _k_0(x):
    ///     def _k_1(y):
    ///         print(x, y)
    ///     _handler_0.handle(('Amb.flip',), _k_1)
    /// _handler_0.handle(('Amb.flip',), _k_0)
    /// ```
    fn emit_with_effect_handler_cps(&mut self, context: &Expr, body: &[Stmt], span: &dx_ir::Span) {
        let id = self.handler_counter;
        self.handler_counter += 1;
        let handler_var = format!("_handler_{id}");

        // Create handler variable
        self.write_indent();
        self.write(&format!("{handler_var} = "));
        self.emit_expr(context);
        self.write("\n");

        // Emit body in CPS form
        let mut k_counter = 0usize;
        self.emit_cps_stmts(body, &handler_var, &mut k_counter);
        self.annotate_span(span);
    }

    /// Recursively emit a list of statements in CPS form.
    /// Finds the first direct `perform`, emits everything before it,
    /// wraps everything after it in a continuation, and calls handler.handle(req, k).
    fn emit_cps_stmts(&mut self, stmts: &[Stmt], handler_var: &str, k_counter: &mut usize) {
        // Find the first statement that directly contains a perform (top-level, not nested in control flow)
        let perform_idx = stmts.iter().position(|s| Self::is_direct_perform(s));

        match perform_idx {
            None => {
                // No performs remaining — emit all statements normally
                for stmt in stmts {
                    self.emit_stmt(stmt);
                }
            }
            Some(idx) => {
                // Emit statements before the perform
                for stmt in &stmts[..idx] {
                    self.emit_stmt(stmt);
                }

                // Extract perform info: target variable name, effect label, args
                let (target, label, args) = Self::extract_direct_perform(&stmts[idx]);

                let rest = &stmts[idx + 1..];
                let param = target.unwrap_or_else(|| "_".to_string());
                let cont_name = format!("_k_{}", *k_counter);
                *k_counter += 1;

                // Create continuation function for the rest of the body
                self.writeln(&format!("def {cont_name}({param}):"));
                self.indent();
                if rest.is_empty() && !Self::any_direct_perform(rest) {
                    self.writeln("pass");
                } else if rest.is_empty() {
                    self.writeln("pass");
                } else {
                    self.emit_cps_stmts(rest, handler_var, k_counter);
                }
                self.dedent();

                // Call handler.handle(request_tuple, continuation)
                self.write_indent();
                self.write(&format!("{handler_var}.handle(('{}',", label));
                for arg in &args {
                    self.write(" ");
                    self.emit_expr(arg);
                    self.write(",");
                }
                self.write(&format!("), {cont_name})\n"));
            }
        }
    }

    /// Check if a statement is a direct perform (not nested in if/for/while).
    fn is_direct_perform(stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Expr(e) => matches!(&e.kind, ExprKind::Perform(_)),
            StmtKind::Assign { value, .. } => matches!(&value.kind, ExprKind::Perform(_)),
            StmtKind::Reassign { value, .. } | StmtKind::AnnReassign { value, .. } => matches!(&value.kind, ExprKind::Perform(_)),
            _ => false,
        }
    }

    /// Check if any statement in the slice is a direct perform.
    fn any_direct_perform(stmts: &[Stmt]) -> bool {
        stmts.iter().any(|s| Self::is_direct_perform(s))
    }

    /// Extract (target_name, effect_label, args) from a direct perform statement.
    fn extract_direct_perform(stmt: &Stmt) -> (Option<String>, String, Vec<Expr>) {
        let (target, inner) = match &stmt.kind {
            StmtKind::Expr(e) => {
                if let ExprKind::Perform(inner) = &e.kind {
                    (None, inner.as_ref())
                } else {
                    unreachable!()
                }
            }
            StmtKind::Assign { target, value, .. } => {
                if let ExprKind::Perform(inner) = &value.kind {
                    let name = if let Pattern::Name(n, _) = target {
                        Some(n.clone())
                    } else {
                        None
                    };
                    (name, inner.as_ref())
                } else {
                    unreachable!()
                }
            }
            StmtKind::Reassign { target, value, .. } => {
                if let ExprKind::Perform(inner) = &value.kind {
                    let name = if let ExprKind::Ident(n) = &target.kind {
                        Some(n.clone())
                    } else {
                        None
                    };
                    (name, inner.as_ref())
                } else {
                    unreachable!()
                }
            }
            StmtKind::AnnReassign { target, value, .. } => {
                if let ExprKind::Perform(inner) = &value.kind {
                    let name = if let ExprKind::Ident(n) = &target.kind {
                        Some(n.clone())
                    } else {
                        None
                    };
                    (name, inner.as_ref())
                } else {
                    unreachable!()
                }
            }
            _ => unreachable!(),
        };

        let label = Self::extract_effect_label(inner);
        let args = if let ExprKind::Call { args, .. } = &inner.kind {
            args.clone()
        } else {
            vec![]
        };

        (target, label, args)
    }

    fn emit_fundef(&mut self, fun: &FunDef) {
        self.write_indent();
        if fun.is_async {
            self.write("async ");
        }
        self.write("def ");
        self.write(&fun.name);
        self.write("(");
        let mut emitted_kw_sep = false;
        let mut need_sep = false;
        for (i, param) in fun.params.iter().enumerate() {
            if need_sep { self.write(", "); }
            match param.kind {
                ParamKind::Args => self.write("*"),
                ParamKind::Kwargs => self.write("**"),
                ParamKind::KeywordOnly => {
                    if !emitted_kw_sep {
                        self.write("*, ");
                        emitted_kw_sep = true;
                    }
                }
                ParamKind::Positional | ParamKind::PositionalOnly => {}
            }
            self.write(&param.name);
            if let Some(annot) = &param.type_annot {
                self.write(": ");
                self.emit_type_annot(annot);
            }
            if let Some(default) = &param.default {
                self.write(" = ");
                self.emit_expr(default);
            }
            need_sep = true;
            if matches!(param.kind, ParamKind::PositionalOnly)
                && !matches!(
                    fun.params.get(i + 1).map(|next| next.kind),
                    Some(ParamKind::PositionalOnly)
                )
            {
                self.write(", /");
            }
        }
        self.write(")");
        if let Some(rt) = &fun.return_type {
            self.write(" -> ");
            self.emit_type_annot(rt);
        }
        self.write(":\n");
        self.annotate_span(&fun.span);
        self.indent();
        self.fun_depth += 1;

        // Precedence: 1) TOML function_rewrites  2) source-level rewrite  3) original body
        let toml_rewrite = self.config.as_ref()
            .and_then(|c| c.function_rewrites.get(&fun.name))
            .map(|r| r.body.clone());
        if let Some(lines) = toml_rewrite {
            for line in &lines {
                self.writeln(line);
            }
        } else if let Some(body) = self.source_rewrites.get(&fun.name).cloned() {
            self.emit_body(&body);
        } else {
            self.emit_body(&fun.body);
        }
        self.fun_depth -= 1;
        self.dedent();
    }

    /// Emit a `@smooth_primitive` decorated function as a tape-aware wrapper.
    fn emit_smooth_primitive(&mut self, fun: &FunDef) {
        use crate::symdiff;

        let params: Vec<&str> = fun.params.iter().map(|p| p.name.as_str()).collect();
        let has_fused_backward = self.smooth_backwards.contains_key(&fun.name);

        // Emit: def name(params):
        self.write_indent();
        self.write("def ");
        self.write(&fun.name);
        self.write("(");
        for (i, p) in params.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(p);
        }
        self.write("):\n");
        self.indent();

        // Extract primals: _p_val = p.val if isinstance(p, _DxVar) else p
        for p in &params {
            self.write_indent();
            self.write(&format!("_{}_val = {}.val if isinstance({}, _DxVar) else {}\n", p, p, p, p));
        }

        // Compute forward value: emit original body with primals substituted
        // We emit the body as-is but replace param references with _param_val
        // Strategy: emit a local forward computation using _param_val variables
        self.write_indent();
        self.write("_val = ");
        let return_expr = Self::extract_return_expr(&fun.body);
        if let Some(ret) = &return_expr {
            self.emit_expr_with_primals(ret, &params);
        } else {
            // Fallback: emit body as function, call it
            self.write("None  # could not extract return expression\n");
            self.dedent();
            return;
        }
        self.write("\n");

        // Check if any param is _DxVar
        self.write_indent();
        self.write("if ");
        for (i, p) in params.iter().enumerate() {
            if i > 0 { self.write(" or "); }
            self.write(&format!("isinstance({}, _DxVar)", p));
        }
        self.write(":\n");
        self.indent();

        // Find tape
        self.write_indent();
        self.write("_tape = ");
        for (i, p) in params.iter().enumerate() {
            if i > 0 { self.write(" if _tape is not None else "); }
            self.write(&format!("{}.tape if isinstance({}, _DxVar) else None", p, p));
        }
        if params.len() > 1 {
            // Need proper chaining
            self.out.truncate(self.out.rfind("_tape = ").unwrap() + "_tape = ".len());
            // Re-emit as: next(t for t in [p1.tape if ..., p2.tape if ...] if t is not None)
            self.write("next(t for t in [");
            for (i, p) in params.iter().enumerate() {
                if i > 0 { self.write(", "); }
                self.write(&format!("{}.tape if isinstance({}, _DxVar) else None", p, p));
            }
            self.write("] if t is not None)");
        }
        self.write("\n");

        // Create result var
        self.write_indent();
        self.write("_result = _DxVar(_val, len(_tape.vars), _tape)\n");
        self.write_indent();
        self.write("_tape.vars.append(_result)\n");

        // Emit backward function
        self.write_indent();
        self.write("def _bwd(grads):\n");
        self.indent();
        self.write_indent();
        self.write("dout = grads[_result.idx]\n");
        self.write_indent();
        self.write("if dout is None: return\n");

        if has_fused_backward {
            // User-provided backward
            let bwd_fun = self.smooth_backwards.get(&fun.name).unwrap().clone();
            // The backward function has params (original params..., dout)
            // We emit its body, substituting param names with _param_val and the dout param
            let bwd_params: Vec<String> = bwd_fun.params.iter().map(|p| p.name.clone()).collect();
            // The last param is dout (or the gradient output)
            let bwd_ret = Self::extract_return_expr(&bwd_fun.body);
            if let Some(ret) = &bwd_ret {
                if params.len() == 1 {
                    // Single param: backward returns a single gradient
                    self.write_indent();
                    self.write(&format!("_ag(grads, {}.idx if isinstance({}, _DxVar) else -1, ", params[0], params[0]));
                    // Emit backward expression with primals and dout
                    self.emit_expr_with_bwd_primals(ret, &params, &bwd_params);
                    self.write(")\n");
                } else {
                    // Multi-param: backward returns a tuple of gradients
                    if let ExprKind::Tuple(elts) = &ret.kind {
                        for (_i, (elt, p)) in elts.iter().zip(params.iter()).enumerate() {
                            self.write_indent();
                            self.write(&format!("if isinstance({}, _DxVar): _ag(grads, {}.idx, ", p, p));
                            self.emit_expr_with_bwd_primals(elt, &params, &bwd_params);
                            self.write(")\n");
                        }
                    } else {
                        // Single expression for single active param
                        self.write_indent();
                        self.write(&format!("_ag(grads, {}.idx if isinstance({}, _DxVar) else -1, ", params[0], params[0]));
                        self.emit_expr_with_bwd_primals(ret, &params, &bwd_params);
                        self.write(")\n");
                    }
                }
            }
        } else {
            // Autodiscovery: use SymDiff to generate jacobian rows
            let return_expr = return_expr.as_ref().unwrap();
            let result = symdiff::jacobian_rows(return_expr, &params);

            // Emit warnings for unsupported expressions
            for w in &result.warnings {
                eprintln!("warning: @smooth_primitive '{}': {}", fun.name, w);
            }

            // Check: if the body references a param but jrow is zero, it's an error
            for (jrow, p) in result.rows.iter().zip(params.iter()) {
                if Self::is_trivially_zero(jrow) && symdiff::references_var(return_expr, p) {
                    eprintln!(
                        "error: @smooth_primitive '{}': derivative w.r.t. '{}' is zero \
                         but the body references '{}'. The autodiscovery cannot handle this \
                         expression — provide @backward({}) with an explicit backward pass.",
                        fun.name, p, p, fun.name
                    );
                }
            }

            for (_i, (jrow, p)) in result.rows.iter().zip(params.iter()).enumerate() {
                // Skip if jrow is trivially zero
                if Self::is_trivially_zero(jrow) { continue; }
                self.write_indent();
                if params.len() > 1 {
                    self.write(&format!("if isinstance({}, _DxVar): ", p));
                }
                self.write(&format!("_ag(grads, {}.idx", p));
                if params.len() > 1 {
                    self.write(&format!(" if isinstance({}, _DxVar) else -1", p));
                }
                self.write(", ");
                self.emit_expr_with_primals(jrow, &params);
                self.write(" * dout)\n");
            }
        }
        self.dedent(); // end _bwd

        // Record on tape and return
        self.write_indent();
        self.write("_tape.record(_bwd, _result.idx)\n");
        self.write_indent();
        self.write("return _result\n");
        self.dedent(); // end if isinstance

        // Non-AD path: return plain value
        self.write_indent();
        self.write("return _val\n");

        self.dedent(); // end def
    }

    /// Extract the return expression from a function body.
    /// Handles single `return expr` as well as simple bodies.
    fn extract_return_expr(body: &[Stmt]) -> Option<Expr> {
        for stmt in body.iter().rev() {
            if let StmtKind::Return(Some(expr)) = &stmt.kind {
                return Some(expr.clone());
            }
        }
        None
    }

    /// Check if a SymDiff-generated expression is trivially zero.
    fn is_trivially_zero(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Float(v) => *v == 0.0,
            ExprKind::Int(v) => *v == 0,
            _ => false,
        }
    }

    /// Emit an expression, replacing parameter names with `_param_val` (primal values).
    fn emit_expr_with_primals(&mut self, expr: &Expr, params: &[&str]) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if params.contains(&name.as_str()) {
                    self.write(&format!("_{}_val", name));
                } else {
                    self.write(name);
                }
            }
            ExprKind::BinOp { op, left, right } => {
                self.write("(");
                self.emit_expr_with_primals(left, params);
                self.write(&format!(" {} ", binop_str(*op)));
                self.emit_expr_with_primals(right, params);
                self.write(")");
            }
            ExprKind::UnaryOp { op, operand } => {
                self.write(unaryop_str(*op));
                self.emit_expr_with_primals(operand, params);
            }
            ExprKind::Call { func, args, kwargs } => {
                self.emit_expr_with_primals(func, params);
                self.write("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr_with_primals(arg, params);
                }
                for (i, (name, val)) in kwargs.iter().enumerate() {
                    if i > 0 || !args.is_empty() { self.write(", "); }
                    if name == "**" {
                        self.write("**");
                        self.emit_expr_with_primals(val, params);
                    } else {
                        self.write(name);
                        self.write("=");
                        self.emit_expr_with_primals(val, params);
                    }
                }
                self.write(")");
            }
            ExprKind::Member { obj, field } => {
                self.emit_expr_with_primals(obj, params);
                self.write(".");
                self.write(field);
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                self.write("(");
                self.emit_expr_with_primals(then_expr, params);
                self.write(" if ");
                self.emit_expr_with_primals(cond, params);
                self.write(" else ");
                self.emit_expr_with_primals(else_expr, params);
                self.write(")");
            }
            // For anything else, fall back to normal emit
            _ => self.emit_expr(expr),
        }
    }

    /// Emit expression from a backward function body, substituting:
    /// - original param names → `_param_val`
    /// - the last backward param (dout) → `dout`
    fn emit_expr_with_bwd_primals(&mut self, expr: &Expr, orig_params: &[&str], bwd_params: &[String]) {
        // In a backward function like `def bwd(x, dout): return dout if x > 0 else 0.0`
        // bwd_params = ["x", "dout"]
        // orig_params = ["x"]
        // We replace "x" → "_x_val" and "dout" → "dout" (the local from _bwd)
        let dout_name = bwd_params.last().map(|s| s.as_str()).unwrap_or("dout");
        match &expr.kind {
            ExprKind::Ident(name) => {
                if name == dout_name {
                    self.write("dout");
                } else if orig_params.contains(&name.as_str()) {
                    self.write(&format!("_{}_val", name));
                } else {
                    self.write(name);
                }
            }
            ExprKind::BinOp { op, left, right } => {
                self.write("(");
                self.emit_expr_with_bwd_primals(left, orig_params, bwd_params);
                self.write(&format!(" {} ", binop_str(*op)));
                self.emit_expr_with_bwd_primals(right, orig_params, bwd_params);
                self.write(")");
            }
            ExprKind::UnaryOp { op, operand } => {
                self.write(unaryop_str(*op));
                self.emit_expr_with_bwd_primals(operand, orig_params, bwd_params);
            }
            ExprKind::Call { func, args, kwargs } => {
                self.emit_expr_with_bwd_primals(func, orig_params, bwd_params);
                self.write("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr_with_bwd_primals(arg, orig_params, bwd_params);
                }
                for (i, (name, val)) in kwargs.iter().enumerate() {
                    if i > 0 || !args.is_empty() { self.write(", "); }
                    if name == "**" {
                        self.write("**");
                        self.emit_expr_with_bwd_primals(val, orig_params, bwd_params);
                    } else {
                        self.write(name);
                        self.write("=");
                        self.emit_expr_with_bwd_primals(val, orig_params, bwd_params);
                    }
                }
                self.write(")");
            }
            ExprKind::Member { obj, field } => {
                self.emit_expr_with_bwd_primals(obj, orig_params, bwd_params);
                self.write(".");
                self.write(field);
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                self.write("(");
                self.emit_expr_with_bwd_primals(then_expr, orig_params, bwd_params);
                self.write(" if ");
                self.emit_expr_with_bwd_primals(cond, orig_params, bwd_params);
                self.write(" else ");
                self.emit_expr_with_bwd_primals(else_expr, orig_params, bwd_params);
                self.write(")");
            }
            _ => self.emit_expr(expr),
        }
    }

    fn emit_classdef(&mut self, class: &ClassDef) {
        // Value classes → NamedTuple with arithmetic (all dialects)
        if Self::is_value_class(&class.body) {
            let use_pytree = self.config.as_ref()
                .map(|c| c.value_class.style == "pytree")
                .unwrap_or(false);
            if use_pytree {
                self.emit_value_class_pytree(class);
            } else {
                self.emit_value_class_namedtuple(class);
            }
            return;
        }

        self.write_indent();
        self.write("class ");
        self.write(&class.name);
        if !class.bases.is_empty() {
            self.write("(");
            for (i, base) in class.bases.iter().enumerate() {
                if i > 0 { self.write(", "); }
                self.emit_expr(base);
            }
            self.write(")");
        }
        self.write(":\n");
        self.indent();
        self.emit_body(&class.body);
        self.dedent();
    }

    /// Emit a value class (only typed fields, no methods) as a NamedTuple
    /// with arithmetic operators for gradient update support.
    fn emit_value_class_namedtuple(&mut self, class: &ClassDef) {
        let name = &class.name;

        // class Net(NamedTuple):
        self.write_indent();
        self.write("class ");
        self.write(name);
        self.write("(NamedTuple):\n");
        self.indent();

        // Typed fields
        for stmt in &class.body {
            if let StmtKind::Assign { target, type_annot, value } = &stmt.kind {
                self.write_indent();
                self.emit_pattern(target);
                if let Some(annot) = type_annot {
                    self.write(": ");
                    self.emit_type_annot(annot);
                }
                self.write(" = ");
                self.emit_expr(value);
                self.write("\n");
            }
        }

        // Collect field names for explicit arithmetic (torch.compile-friendly)
        let fields: Vec<String> = class.body.iter().filter_map(|stmt| {
            if let StmtKind::Assign { target, .. } = &stmt.kind {
                if let Pattern::Name(n, _) = target {
                    return Some(n.clone());
                }
            }
            None
        }).collect();

        // Arithmetic methods — explicit field access (not generator expressions)
        // so that torch.compile / Dynamo can trace through them.
        self.write("\n");

        // __sub__
        self.writeln("def __sub__(self, other):");
        self.indent();
        self.write_indent();
        self.write(&format!("return {}(", name));
        for (i, f) in fields.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} - other.{f}"));
        }
        self.write(")\n");
        self.dedent();

        // __add__
        self.writeln("def __add__(self, other):");
        self.indent();
        self.write_indent();
        self.write(&format!("return {}(", name));
        for (i, f) in fields.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} + other.{f}"));
        }
        self.write(")\n");
        self.dedent();

        // __mul__ (element-wise or scalar broadcast)
        self.writeln("def __mul__(self, other):");
        self.indent();
        let guard = self.config.as_ref()
            .map(|c| c.namedtuple_arithmetic.scalar_guard.as_str())
            .unwrap_or("not isinstance(other, tuple)");
        self.writeln(&format!("if {guard}:"));
        self.indent();
        self.write_indent();
        self.write(&format!("return {}(", name));
        for (i, f) in fields.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} * other"));
        }
        self.write(")\n");
        self.dedent();
        self.write_indent();
        self.write(&format!("return {}(", name));
        for (i, f) in fields.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} * other.{f}"));
        }
        self.write(")\n");
        self.dedent();

        // __rmul__
        self.writeln("def __rmul__(self, other):");
        self.indent();
        self.writeln("return self.__mul__(other)");
        self.dedent();

        // __neg__
        self.writeln("def __neg__(self):");
        self.indent();
        self.write_indent();
        self.write(&format!("return {}(", name));
        for (i, f) in fields.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("-self.{f}"));
        }
        self.write(")\n");
        self.dedent();

        self.dedent();
    }

    /// Emit a value class as a plain Python class + pytree registration.
    /// NOT a tuple subclass — so torch.compile can trace `float * MyClass`
    /// without Dynamo intercepting it as sequence repetition.
    fn emit_value_class_pytree(&mut self, class: &ClassDef) {
        let name = &class.name;

        // Collect field names
        let fields: Vec<String> = class.body.iter().filter_map(|stmt| {
            if let StmtKind::Assign { target, .. } = &stmt.kind {
                if let Pattern::Name(n, _) = target {
                    return Some(n.clone());
                }
            }
            None
        }).collect();
        let field_names: Vec<&str> = fields.iter().map(|n| n.as_str()).collect();

        // class Net:
        self.write_indent();
        self.writeln(&format!("class {name}:"));
        self.indent();

        // __slots__
        self.write_indent();
        self.write("__slots__ = (");
        for (i, f) in field_names.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("'{f}'"));
        }
        self.write(")\n");

        // __init__ with type annotations from original class body
        self.write_indent();
        self.write("def __init__(self");
        for stmt in &class.body {
            if let StmtKind::Assign { target, type_annot, .. } = &stmt.kind {
                if let Pattern::Name(n, _) = target {
                    self.write(", ");
                    self.write(n);
                    if let Some(annot) = type_annot {
                        self.write(": ");
                        self.emit_type_annot(annot);
                    }
                    self.write("=None");
                }
            }
        }
        self.write("):\n");
        self.indent();
        for f in &field_names {
            self.writeln(&format!("self.{f} = {f}"));
        }
        self.dedent();

        // __repr__
        self.writeln("def __repr__(self):");
        self.indent();
        self.write_indent();
        self.write("return f\"");
        self.write(name);
        self.write("(");
        for (i, f) in field_names.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("{f}={{self.{f}}}"));
        }
        self.write(")\"\n");
        self.dedent();

        // Arithmetic: __sub__
        self.write("\n");
        self.writeln("def __sub__(self, other):");
        self.indent();
        self.write_indent();
        self.write(&format!("return {name}("));
        for (i, f) in field_names.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} - other.{f}"));
        }
        self.write(")\n");
        self.dedent();

        // __add__
        self.writeln("def __add__(self, other):");
        self.indent();
        self.write_indent();
        self.write(&format!("return {name}("));
        for (i, f) in field_names.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} + other.{f}"));
        }
        self.write(")\n");
        self.dedent();

        // __mul__
        let guard = self.config.as_ref()
            .map(|c| c.namedtuple_arithmetic.scalar_guard.clone())
            .unwrap_or_else(|| "not isinstance(other, tuple)".into());
        self.writeln("def __mul__(self, other):");
        self.indent();
        self.writeln(&format!("if {guard}:"));
        self.indent();
        self.write_indent();
        self.write(&format!("return {name}("));
        for (i, f) in field_names.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} * other"));
        }
        self.write(")\n");
        self.dedent();
        self.write_indent();
        self.write(&format!("return {name}("));
        for (i, f) in field_names.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("self.{f} * other.{f}"));
        }
        self.write(")\n");
        self.dedent();

        // __rmul__
        self.writeln("def __rmul__(self, other):");
        self.indent();
        self.writeln("return self.__mul__(other)");
        self.dedent();

        // __neg__
        self.writeln("def __neg__(self):");
        self.indent();
        self.write_indent();
        self.write(&format!("return {name}("));
        for (i, f) in field_names.iter().enumerate() {
            if i > 0 { self.write(", "); }
            self.write(&format!("-self.{f}"));
        }
        self.write(")\n");
        self.dedent();

        self.dedent();

        // Pytree registration — so torch.func.grad can differentiate through it
        self.write_indent();
        self.write(&format!("register_pytree_node({name}, "));
        self.write(&format!("lambda n: ([{}], None), ", field_names.iter().map(|f| format!("n.{f}")).collect::<Vec<_>>().join(", ")));
        self.write(&format!("lambda vs, _: {name}(*vs))\n"));
    }

    fn emit_effectdef(&mut self, effect: &EffectDef) {
        // Emit as a Python class with abstract methods
        self.write_indent();
        self.write("class ");
        self.write(&effect.name);
        self.write(":\n");
        self.indent();
        self.writeln("\"\"\"Effect declaration (dx)\"\"\"");
        for op in &effect.operations {
            self.write_indent();
            self.write("def ");
            self.write(&op.name);
            self.write("(self");
            for param in &op.params {
                self.write(", ");
                self.write(&param.name);
                if let Some(annot) = &param.type_annot {
                    self.write(": ");
                    self.emit_type_annot(annot);
                }
            }
            self.write(")");
            if let Some(rt) = &op.return_type {
                self.write(" -> ");
                self.emit_type_annot(rt);
            }
            self.write(": ...\n");
        }
        self.dedent();
    }

    /// Emit type class dispatch functions.
    ///
    /// For each type class method, emits:
    /// 1. Instance methods as mangled functions: `Show__show__int(x)`
    /// 2. A dispatch function: `def show(x): if isinstance(x, int): ...`
    fn emit_typeclass_dispatch(
        &mut self,
        tc_methods: &HashMap<String, Vec<String>>,
        tc_instances: &HashMap<(String, String), Vec<(String, FunDef)>>,
    ) {
        // Map Python type names for isinstance checks
        fn py_type_name(type_arg: &str) -> &str {
            match type_arg {
                "string" => "str",
                _ => type_arg,
            }
        }

        // Subclass priority: more specific types must be checked first (bool before int)
        fn type_priority(t: &str) -> u8 {
            match t {
                "bool" => 0,  // bool is subclass of int in Python
                _ => 1,
            }
        }

        for (class_name, method_names) in tc_methods {
            for method_name in method_names {
                let key = (class_name.clone(), method_name.clone());
                let instances = match tc_instances.get(&key) {
                    Some(insts) => {
                        // Sort: subclasses first
                        let mut sorted = insts.clone();
                        sorted.sort_by_key(|(t, _)| type_priority(t));
                        sorted
                    }
                    None => continue,
                };
                let instances = &instances;

                // 1. Emit mangled instance functions
                for (type_arg, fun) in instances {
                    let mangled = format!("{class_name}__{method_name}__{type_arg}");
                    self.write_indent();
                    self.write(&format!("def {mangled}("));
                    for (i, p) in fun.params.iter().enumerate() {
                        if i > 0 { self.write(", "); }
                        self.write(&p.name);
                    }
                    self.write("):\n");
                    self.indent();
                    self.fun_depth += 1;
                    self.emit_body(&fun.body);
                    self.fun_depth -= 1;
                    self.dedent();
                }

                // 2. Emit dispatch function
                let first_instance_params = &instances[0].1.params;
                self.write_indent();
                self.write(&format!("def {method_name}("));
                for (i, p) in first_instance_params.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.write(&p.name);
                }
                self.write("):\n");
                self.indent();
                // Dispatch on type of first argument
                let first_param = &first_instance_params[0].name;
                let args_str: String = first_instance_params.iter()
                    .map(|p| p.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                for (type_arg, _) in instances {
                    let mangled = format!("{class_name}__{method_name}__{type_arg}");
                    let py_type = py_type_name(type_arg);
                    self.writeln(&format!("if isinstance({first_param}, {py_type}): return {mangled}({args_str})"));
                }
                self.writeln(&format!(
                    "raise TypeError(f\"No {class_name} instance for {{type({first_param}).__name__}}\")"
                ));
                self.dedent();
            }
        }
    }

    fn emit_import(&mut self, import: &Import) {
        // Strip imports configured in backend config or hardcoded per dialect
        if let ImportKind::Module { path, alias } = &import.kind {
            if let Some(cfg) = &self.config {
                if cfg.should_strip_import(path, alias.as_deref()) {
                    return;
                }
            } else if self.dialect == Dialect::PyTorch || self.dialect == Dialect::Jax {
                if path.len() == 1 && path[0] == "numpy" && alias.as_deref() == Some("np") {
                    return;
                }
            }
        }

        self.write_indent();
        match &import.kind {
            ImportKind::Module { path, alias } => {
                self.write("import ");
                self.write(&path.join("."));
                if let Some(a) = alias {
                    self.write(" as ");
                    self.write(a);
                }
                self.write("\n");
            }
            ImportKind::From { path, names } => {
                self.write("from ");
                self.write(&path.join("."));
                self.write(" import ");
                for (i, (name, alias)) in names.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.write(name);
                    if let Some(a) = alias {
                        self.write(" as ");
                        self.write(a);
                    }
                }
                self.write("\n");
            }
            ImportKind::Star { path } => {
                self.write("from ");
                self.write(&path.join("."));
                self.write(" import *\n");
            }
        }
    }

    fn emit_body(&mut self, stmts: &[Stmt]) {
        if stmts.is_empty() {
            self.writeln("pass");
        } else {
            for stmt in stmts {
                self.emit_stmt(stmt);
            }
        }
    }

    // ── Expressions ──

    fn emit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Int(n) => self.write(&n.to_string()),
            ExprKind::Float(f) => {
                let s = format!("{}", f);
                // Ensure float representation has a dot
                if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                    self.write(&format!("{}.0", s));
                } else {
                    self.write(&s);
                }
            }
            ExprKind::Str(s) => {
                self.write("\"");
                self.write(&s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"));
                self.write("\"");
            }
            ExprKind::Bytes(bs) => {
                self.write("b\"");
                self.write(
                    &String::from_utf8_lossy(bs)
                        .replace('\\', "\\\\")
                        .replace('"', "\\\"")
                        .replace('\n', "\\n"),
                );
                self.write("\"");
            }
            ExprKind::Bool(b) => self.write(if *b { "True" } else { "False" }),
            ExprKind::None => self.write("None"),
            ExprKind::Ellipsis => self.write("..."),
            ExprKind::Ident(name) => self.write(name),

            ExprKind::Member { obj, field } => {
                // Try framework-specific rewriting (np.exp → torch.exp / jnp.exp)
                if let Some(rewritten) = self.try_rewrite_member(obj, field) {
                    self.write(&rewritten);
                } else {
                    self.emit_expr(obj);
                    self.write(".");
                    self.write(field);
                }
            }

            ExprKind::BinOp { op, left, right } => {
                self.write("(");
                self.emit_expr(left);
                self.write(" ");
                self.write(binop_str(*op));
                self.write(" ");
                self.emit_expr(right);
                self.write(")");
            }
            ExprKind::UnaryOp { op, operand } => {
                self.write(unaryop_str(*op));
                self.emit_expr(operand);
            }
            ExprKind::Call { func, args, kwargs } => {
                // Wrap call result if configured (e.g. JAX: np.random.* → jnp.array(...))
                let wrapper = self.should_wrap_call(func);
                if let Some(ref w) = wrapper {
                    self.write(w);
                    self.write("(");
                }

                self.emit_expr(func);
                self.write("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr(arg);
                }
                for (i, (name, val)) in kwargs.iter().enumerate() {
                    if i > 0 || !args.is_empty() { self.write(", "); }
                    if name == "**" {
                        self.write("**");
                        self.emit_expr(val);
                    } else {
                        self.write(name);
                        self.write("=");
                        self.emit_expr(val);
                    }
                }
                self.write(")");

                if wrapper.is_some() { self.write(")"); }
            }
            ExprKind::Index { obj, index } => {
                self.emit_expr(obj);
                self.write("[");
                // Multi-dim index: emit tuple contents without parens
                if let ExprKind::Tuple(items) = &index.kind {
                    for (i, item) in items.iter().enumerate() {
                        if i > 0 { self.write(", "); }
                        self.emit_expr(item);
                    }
                } else {
                    self.emit_expr(index);
                }
                self.write("]");
            }
            ExprKind::Slice { start, stop, step } => {
                if let Some(s) = start { self.emit_expr(s); }
                self.write(":");
                if let Some(s) = stop { self.emit_expr(s); }
                if let Some(st) = step {
                    self.write(":");
                    self.emit_expr(st);
                }
            }
            ExprKind::Lambda { params, body } => {
                self.write("lambda ");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.write(&p.name);
                    if let Some(annot) = &p.type_annot {
                        self.write(": ");
                        self.emit_type_annot(annot);
                    }
                }
                self.write(": ");
                self.emit_expr(body);
            }
            ExprKind::List(elts) => {
                self.write("[");
                for (i, e) in elts.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr(e);
                }
                self.write("]");
            }
            ExprKind::Tuple(elts) => {
                self.write("(");
                for (i, e) in elts.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr(e);
                }
                if elts.len() == 1 { self.write(","); }
                self.write(")");
            }
            ExprKind::Dict(pairs) => {
                self.write("{");
                for (i, (k, v)) in pairs.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr(k);
                    self.write(": ");
                    self.emit_expr(v);
                }
                self.write("}");
            }
            ExprKind::DictComp { key, value, generators } => {
                self.write("{");
                self.emit_expr(key);
                self.write(": ");
                self.emit_expr(value);
                for comp in generators {
                    if comp.is_async { self.write(" async"); }
                    self.write(" for ");
                    self.emit_pattern(&comp.target);
                    self.write(" in ");
                    self.emit_expr(&comp.iter);
                    for cond in &comp.conds {
                        self.write(" if ");
                        self.emit_expr(cond);
                    }
                }
                self.write("}");
            }
            ExprKind::Set(elts) => {
                self.write("{");
                for (i, e) in elts.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr(e);
                }
                self.write("}");
            }
            ExprKind::ListComp { elt, generators } => {
                self.write("[");
                self.emit_expr(elt);
                for comp in generators {
                    if comp.is_async { self.write(" async"); }
                    self.write(" for ");
                    self.emit_pattern(&comp.target);
                    self.write(" in ");
                    self.emit_expr(&comp.iter);
                    for cond in &comp.conds {
                        self.write(" if ");
                        self.emit_expr(cond);
                    }
                }
                self.write("]");
            }
            ExprKind::FString(parts) => {
                self.write("f\"");
                for part in parts {
                    match part {
                        FStringPart::Literal(s) => {
                            self.write(&s.replace('{', "{{").replace('}', "}}"));
                        }
                        FStringPart::Expr(e) => {
                            self.write("{");
                            self.emit_expr(e);
                            self.write("}");
                        }
                        FStringPart::ExprWithSpec(e, spec) => {
                            self.write("{");
                            self.emit_expr(e);
                            self.write(":");
                            self.write(spec);
                            self.write("}");
                        }
                    }
                }
                self.write("\"");
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                self.emit_expr(then_expr);
                self.write(" if ");
                self.emit_expr(cond);
                self.write(" else ");
                self.emit_expr(else_expr);
            }
            ExprKind::Perform(inner) => {
                if self.in_effect_body {
                    // Inside a with-handler body: emit as generator yield.
                    // `perform IO.read(path)` → `(yield ('IO.read', path))`
                    let label = Self::extract_effect_label(inner);
                    self.write("(yield ('");
                    self.write(&label);
                    self.write("',");
                    // Emit args if the inner is a Call
                    if let ExprKind::Call { args, .. } = &inner.kind {
                        for arg in args {
                            self.write(" ");
                            self.emit_expr(arg);
                            self.write(",");
                        }
                    }
                    self.write("))");
                } else {
                    // Outside handler context: lower to function call
                    self.write("dx_perform(");
                    self.emit_expr(inner);
                    self.write(")");
                }
            }

            ExprKind::Derivative { body, wrt } => {
                self.emit_derivative(body, wrt);
            }

            ExprKind::Grad { func, wrt } => {
                let grad_fn = self.grad_function().to_string();
                self.write(&grad_fn);
                self.write("(");
                self.emit_expr(func);
                if let Some(w) = wrt {
                    self.write(", ");
                    self.emit_expr(w);
                }
                self.write(")");
            }
            ExprKind::Resume(val) => {
                self.write("dx_resume(");
                self.emit_expr(val);
                self.write(")");
            }
            ExprKind::Await(inner) => {
                self.write("(await ");
                self.emit_expr(inner);
                self.write(")");
            }
            ExprKind::Yield(expr) => {
                if let Some(e) = expr {
                    self.write("(yield ");
                    self.emit_expr(e);
                    self.write(")");
                } else {
                    self.write("(yield)");
                }
            }
            ExprKind::YieldFrom(inner) => {
                self.write("(yield from ");
                self.emit_expr(inner);
                self.write(")");
            }
            ExprKind::Starred(inner) => {
                self.write("*");
                self.emit_expr(inner);
            }
            ExprKind::Walrus { target, value } => {
                self.write("(");
                self.write(target);
                self.write(" := ");
                self.emit_expr(value);
                self.write(")");
            }
        }
    }

    fn grad_function(&self) -> &str {
        if let Some(cfg) = &self.config {
            return &cfg.derivative.grad_function;
        }
        match self.dialect {
            Dialect::PyTorch => "torch.func.grad",
            Dialect::Jax => "jax.grad",
            Dialect::Python => "dx_grad",
        }
    }

    fn argnums_keyword(&self) -> &str {
        if let Some(cfg) = &self.config {
            return &cfg.derivative.argnums_keyword;
        }
        "argnums"
    }

    /// Emit derivative expression: `d loss(net, x, y) / d net`
    ///
    /// For framework dialects, decomposes the body Call to emit:
    ///   torch.func.grad(loss)(net, x, y)   — PyTorch
    ///   jax.grad(loss)(net, x, y)           — JAX
    ///
    /// Falls back to lambda wrapping for non-Call bodies or when wrt
    /// isn't a direct argument.
    fn emit_derivative(&mut self, body: &Expr, wrt: &Expr) {
        let grad_fn = self.grad_function().to_string();
        let argnums_kw = self.argnums_keyword().to_string();

        // Try to decompose body as f(arg0, arg1, ...) where wrt is one of the args
        if let ExprKind::Call { func, args, kwargs: _ } = &body.kind {
            let wrt_name = match &wrt.kind {
                ExprKind::Ident(n) => Some(n.as_str()),
                _ => None,
            };

            let pos = wrt_name.and_then(|name| {
                args.iter().position(|a| {
                    matches!(&a.kind, ExprKind::Ident(n) if n == name)
                })
            });

            if let Some(p) = pos {
                self.write(&grad_fn);
                self.write("(");
                self.emit_expr(func);
                if p > 0 {
                    self.write(&format!(", {}={}", argnums_kw, p));
                }
                self.write(")(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_expr(arg);
                }
                self.write(")");
                return;
            }
        }

        // Fallback: wrap in lambda
        self.write(&grad_fn);
        self.write("(lambda ");
        self.emit_expr(wrt);
        self.write(": ");
        self.emit_expr(body);
        self.write(")(");
        self.emit_expr(wrt);
        self.write(")");
    }

    // ── Patterns ──

    fn emit_pattern(&mut self, pattern: &Pattern) {
        match pattern {
            Pattern::Name(name, _) => self.write(name),
            Pattern::Tuple(pats, _) => {
                for (i, p) in pats.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_pattern(p);
                }
            }
            Pattern::Star(Some(name), _) => {
                self.write("*");
                self.write(name);
            }
            Pattern::Star(None, _) => self.write("*_"),
            Pattern::Wildcard(_) => self.write("_"),
        }
    }

    // ── Type annotations ──

    fn emit_type_annot(&mut self, annot: &TypeAnnot) {
        match &annot.kind {
            TypeAnnotKind::Named(name) => self.write(name),
            TypeAnnotKind::StringExpr(text) => {
                self.write("\"");
                self.write(text);
                self.write("\"");
            }
            TypeAnnotKind::Subscript { name, args } => {
                // Tensor[m, n] → framework type (config-driven or hardcoded)
                if let Some(cfg) = &self.config {
                    if let Some(replacement) = cfg.type_rewrites.get(name.as_str()).cloned() {
                        self.write(&replacement);
                        return;
                    }
                }
                if name == "Tensor" {
                    match self.dialect {
                        Dialect::PyTorch => { self.write("torch.Tensor"); return; }
                        Dialect::Jax => { self.write("jnp.ndarray"); return; }
                        Dialect::Python => {
                            // Plain Python: no Tensor type exists, use bare name
                            self.write("object");
                            return;
                        }
                    }
                }
                self.write(name);
                self.write("[");
                for (i, a) in args.iter().enumerate() {
                    if i > 0 { self.write(", "); }
                    self.emit_type_annot(a);
                }
                self.write("]");
            }
            TypeAnnotKind::NatLit(n) => self.write(&n.to_string()),
            TypeAnnotKind::IntLit(n) => self.write(&n.to_string()),
            TypeAnnotKind::NatBinOp { op, left, right } => {
                self.emit_type_annot(left);
                self.write(match op {
                    NatOp::Add => " + ",
                    NatOp::Mul => " * ",
                });
                self.emit_type_annot(right);
            }
            TypeAnnotKind::Union(types) => {
                for (i, t) in types.iter().enumerate() {
                    if i > 0 { self.write(" | "); }
                    self.emit_type_annot(t);
                }
            }
            TypeAnnotKind::Optional(inner) => {
                self.write("Optional[");
                self.emit_type_annot(inner);
                self.write("]");
            }
            TypeAnnotKind::Callable { params, ret, syntax } => {
                self.write("Callable[");
                match syntax {
                    CallableSyntax::Ellipsis => self.write("..."),
                    CallableSyntax::ParamList => {
                        self.write("[");
                        for (i, p) in params.iter().enumerate() {
                            if i > 0 { self.write(", "); }
                            self.emit_type_annot(p);
                        }
                        self.write("]");
                    }
                    CallableSyntax::ParamSpec => {
                        if let Some(param) = params.first() {
                            self.emit_type_annot(param);
                        }
                    }
                }
                self.write(", ");
                self.emit_type_annot(ret);
                self.write("]");
            }
            TypeAnnotKind::TypeList(items) => {
                self.write("[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_type_annot(item);
                }
                self.write("]");
            }
            TypeAnnotKind::Unpack(inner) => {
                self.write("*");
                self.emit_type_annot(inner);
            }
            TypeAnnotKind::Ellipsis => self.write("..."),
            TypeAnnotKind::Invalid => self.write("Any"),
            TypeAnnotKind::Unknown => self.write("Any"),
        }
    }
}

/// Map a byte offset in the source to a 1-based line number.
pub fn offset_to_line(source: &str, offset: u32) -> u32 {
    let mut line: u32 = 1;
    for (i, ch) in source.char_indices() {
        if i as u32 >= offset { break; }
        if ch == '\n' { line += 1; }
    }
    line
}

fn binop_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::FloorDiv => "//",
        BinOp::Mod => "%",
        BinOp::Pow => "**",
        BinOp::MatMul => "@",
        BinOp::Eq => "==",
        BinOp::NotEq => "!=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::LtEq => "<=",
        BinOp::GtEq => ">=",
        BinOp::And => "and",
        BinOp::Or => "or",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::LShift => "<<",
        BinOp::RShift => ">>",
        BinOp::In => "in",
        BinOp::NotIn => "not in",
        BinOp::Is => "is",
        BinOp::IsNot => "is not",
    }
}

fn unaryop_str(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Neg => "-",
        UnaryOp::Not => "not ",
        UnaryOp::Invert => "~",
        UnaryOp::Pos => "+",
    }
}

// ── Inline AD runtime for Dialect::Python ──
//
// Emitted in the preamble when the module uses `d expr / d var`.
// ~200 lines of Python implementing reverse-mode AD with:
//   - _DxVar: tracked variable wrapping numpy arrays (or scalars)
//   - _DxTape: records operations for backward pass
//   - dx_grad(fn, argnums): higher-order gradient function
//   - NamedTuple wrapping/unwrapping for record gradients

const DX_AD_RUNTIME: &str = r#"
# ── dx reverse-mode AD runtime ──────────────────────────────────────────────
import numpy as _np

class _DxTape:
    """Global operation tape for reverse-mode AD."""
    __slots__ = ('ops', 'vars', '_grads')
    def __init__(self):
        self.ops = []
        self.vars = []
        self._grads = None
    def new_var(self, val):
        v = _DxVar(val, len(self.vars), self)
        self.vars.append(v)
        return v
    def record(self, backward_fn, out_idx):
        self.ops.append((backward_fn, out_idx))
    def backward(self, loss_idx):
        grads = [None] * len(self.vars)
        loss_val = self.vars[loss_idx].val
        grads[loss_idx] = _np.ones_like(loss_val) if isinstance(loss_val, _np.ndarray) else 1.0
        for backward_fn, _ in reversed(self.ops):
            backward_fn(grads)
        return grads

_dx_tape = None

class _DxVar:
    """Tracked variable on the AD tape."""
    __slots__ = ('val', 'idx', 'tape')
    def __init__(self, val, idx, tape):
        self.val = val
        self.idx = idx
        self.tape = tape
    @property
    def shape(self): return _np.shape(self.val)
    @property
    def T(self): return _dx_transpose(self)
    def __repr__(self): return f"_DxVar({self.val})"
    # ── Arithmetic ──
    def __add__(self, other): return _dx_add(self, other)
    def __radd__(self, other): return _dx_add(other, self)
    def __sub__(self, other): return _dx_sub(self, other)
    def __rsub__(self, other): return _dx_sub(other, self)
    def __mul__(self, other): return _dx_mul(self, other)
    def __rmul__(self, other): return _dx_mul(other, self)
    def __truediv__(self, other): return _dx_div(self, other)
    def __rtruediv__(self, other): return _dx_div(other, self)
    def __neg__(self): return _dx_neg(self)
    def __matmul__(self, other): return _dx_matmul(self, other)
    def __rmatmul__(self, other): return _dx_matmul(other, self)
    def __pow__(self, other): return _dx_pow(self, other)
    def __gt__(self, other):
        a = self.val; return a > (other.val if isinstance(other, _DxVar) else other)
    def __lt__(self, other):
        a = self.val; return a < (other.val if isinstance(other, _DxVar) else other)
    def __ge__(self, other):
        a = self.val; return a >= (other.val if isinstance(other, _DxVar) else other)
    def __le__(self, other):
        a = self.val; return a <= (other.val if isinstance(other, _DxVar) else other)
    def __getitem__(self, idx): return _dx_getitem(self, idx)

def _v(x): return x.val if isinstance(x, _DxVar) else x
def _i(x): return x.idx if isinstance(x, _DxVar) else -1
def _t(x): return x.tape if isinstance(x, _DxVar) else None
def _tape_of(a, b=None):
    t = _t(a)
    return t if t is not None else _t(b)
def _ag(grads, idx, val):
    """Accumulate gradient."""
    if idx < 0 or val is None: return
    if grads[idx] is None: grads[idx] = val
    else: grads[idx] = grads[idx] + val

def _dx_add(a, b):
    av, bv = _v(a), _v(b)
    tape = _tape_of(a, b)
    if tape is None: return av + bv
    out = tape.new_var(av + bv)
    ai, bi = _i(a), _i(b)
    def bw(g):
        dout = g[out.idx]
        if dout is None: return
        if isinstance(av, _np.ndarray) and isinstance(bv, _np.ndarray) and av.shape != bv.shape:
            # broadcasting: sum over broadcasted dims
            _ag(g, ai, _unbroadcast(dout, av.shape))
            _ag(g, bi, _unbroadcast(dout, bv.shape))
        else:
            _ag(g, ai, dout); _ag(g, bi, dout)
    tape.record(bw, out.idx); return out

def _dx_sub(a, b):
    av, bv = _v(a), _v(b)
    tape = _tape_of(a, b)
    if tape is None: return av - bv
    out = tape.new_var(av - bv)
    ai, bi = _i(a), _i(b)
    def bw(g):
        dout = g[out.idx]
        if dout is None: return
        _ag(g, ai, _unbroadcast(dout, _np.shape(av)))
        _ag(g, bi, _unbroadcast(-dout, _np.shape(bv)))
    tape.record(bw, out.idx); return out

def _dx_mul(a, b):
    av, bv = _v(a), _v(b)
    tape = _tape_of(a, b)
    if tape is None: return av * bv
    out = tape.new_var(av * bv)
    ai, bi = _i(a), _i(b)
    def bw(g):
        dout = g[out.idx]
        if dout is None: return
        _ag(g, ai, _unbroadcast(dout * bv, _np.shape(av)))
        _ag(g, bi, _unbroadcast(dout * av, _np.shape(bv)))
    tape.record(bw, out.idx); return out

def _dx_div(a, b):
    av, bv = _v(a), _v(b)
    tape = _tape_of(a, b)
    if tape is None: return av / bv
    out = tape.new_var(av / bv)
    ai, bi = _i(a), _i(b)
    def bw(g):
        dout = g[out.idx]
        if dout is None: return
        _ag(g, ai, _unbroadcast(dout / bv, _np.shape(av)))
        _ag(g, bi, _unbroadcast(-dout * av / (bv * bv), _np.shape(bv)))
    tape.record(bw, out.idx); return out

def _dx_neg(a):
    av = _v(a); tape = _t(a)
    if tape is None: return -av
    out = tape.new_var(-av)
    ai = _i(a)
    def bw(g):
        dout = g[out.idx]
        if dout is not None: _ag(g, ai, -dout)
    tape.record(bw, out.idx); return out

def _dx_matmul(a, b):
    av, bv = _v(a), _v(b)
    tape = _tape_of(a, b)
    if tape is None: return av @ bv
    out = tape.new_var(av @ bv)
    ai, bi = _i(a), _i(b)
    def bw(g):
        dout = g[out.idx]
        if dout is None: return
        if dout.ndim == 1:  # mat @ vec → vec
            _ag(g, ai, _np.outer(dout, bv))
            _ag(g, bi, av.T @ dout)
        else:  # mat @ mat
            _ag(g, ai, dout @ bv.T)
            _ag(g, bi, av.T @ dout)
    tape.record(bw, out.idx); return out

def _dx_pow(a, b):
    av, bv = _v(a), _v(b)
    tape = _tape_of(a, b)
    if tape is None: return av ** bv
    out = tape.new_var(av ** bv)
    ai, bi = _i(a), _i(b)
    def bw(g):
        dout = g[out.idx]
        if dout is None: return
        _ag(g, ai, _unbroadcast(dout * bv * av ** (bv - 1), _np.shape(av)))
    tape.record(bw, out.idx); return out

def _dx_transpose(a):
    av = _v(a); tape = _t(a)
    if tape is None: return av.T
    out = tape.new_var(av.T)
    ai = _i(a)
    def bw(g):
        dout = g[out.idx]
        if dout is not None: _ag(g, ai, dout.T)
    tape.record(bw, out.idx); return out

def _dx_getitem(a, idx):
    av = _v(a); tape = _t(a)
    val = av[idx]
    if tape is None: return val
    out = tape.new_var(val)
    ai = _i(a)
    def bw(g):
        dout = g[out.idx]
        if dout is None: return
        da = _np.zeros_like(av)
        da[idx] = dout if not isinstance(dout, _np.ndarray) else dout
        _ag(g, ai, da)
    tape.record(bw, out.idx); return out

def _unbroadcast(g, shape):
    """Sum out broadcasted dimensions to match target shape."""
    if not isinstance(g, _np.ndarray): return g
    if _np.shape(g) == shape: return g
    if shape == (): return _np.sum(g)
    # Sum leading dims
    while g.ndim > len(shape):
        g = g.sum(axis=0)
    # Sum size-1 dims
    for i, s in enumerate(shape):
        if s == 1 and g.shape[i] != 1:
            g = g.sum(axis=i, keepdims=True)
    return g

# ── numpy interception ──
class _DxNumpy:
    """Drop-in replacement for numpy that tracks operations on _DxVar."""
    def __getattr__(self, name):
        return getattr(_np, name)
    def exp(self, x):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.exp(xv)
        ev = _np.exp(xv); out = tape.new_var(ev); xi = _i(x)
        def bw(g):
            dout = g[out.idx]
            if dout is not None: _ag(g, xi, dout * ev)
        tape.record(bw, out.idx); return out
    def log(self, x):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.log(xv)
        out = tape.new_var(_np.log(xv)); xi = _i(x)
        def bw(g):
            dout = g[out.idx]
            if dout is not None: _ag(g, xi, dout / xv)
        tape.record(bw, out.idx); return out
    def sum(self, x, axis=None, keepdims=False):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.sum(xv, axis=axis, keepdims=keepdims)
        out = tape.new_var(_np.sum(xv, axis=axis, keepdims=keepdims)); xi = _i(x)
        def bw(g):
            dout = g[out.idx]
            if dout is None: return
            if axis is None: _ag(g, xi, _np.full_like(xv, dout))
            else:
                expanded = _np.expand_dims(dout, axis) if not keepdims else dout
                _ag(g, xi, _np.broadcast_to(expanded, xv.shape))
        tape.record(bw, out.idx); return out
    def max(self, x, axis=None, keepdims=False):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.max(xv, axis=axis, keepdims=keepdims)
        mv = _np.max(xv, axis=axis, keepdims=keepdims)
        out = tape.new_var(mv); xi = _i(x)
        def bw(g):
            dout = g[out.idx]
            if dout is None: return
            mk = _np.max(xv, axis=axis, keepdims=True)
            mask = (xv == mk).astype(xv.dtype)
            mask = mask / mask.sum(axis=axis, keepdims=True)
            expanded = _np.expand_dims(dout, axis) if axis is not None and not keepdims else dout
            _ag(g, xi, mask * _np.broadcast_to(expanded, xv.shape) if axis is not None else mask * dout)
        tape.record(bw, out.idx); return out
    def mean(self, x, axis=None, keepdims=False):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.mean(xv, axis=axis, keepdims=keepdims)
        out = tape.new_var(_np.mean(xv, axis=axis, keepdims=keepdims)); xi = _i(x)
        n = xv.size if axis is None else xv.shape[axis]
        def bw(g):
            dout = g[out.idx]
            if dout is None: return
            if axis is None: _ag(g, xi, _np.full_like(xv, dout / n))
            else:
                expanded = _np.expand_dims(dout, axis) if not keepdims else dout
                _ag(g, xi, _np.broadcast_to(expanded, xv.shape) / n)
        tape.record(bw, out.idx); return out
    def zeros(self, *a, **kw): return _np.zeros(*a, **kw)
    def ones(self, *a, **kw): return _np.ones(*a, **kw)
    def array(self, *a, **kw): return _np.array(*a, **kw)
    @property
    def random(self): return _np.random
    def argmax(self, x, **kw): return _np.argmax(_v(x), **kw)
    def sqrt(self, x):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.sqrt(xv)
        sv = _np.sqrt(xv); out = tape.new_var(sv); xi = _i(x)
        def bw(g):
            dout = g[out.idx]
            if dout is not None: _ag(g, xi, dout / (2.0 * sv))
        tape.record(bw, out.idx); return out
    def tanh(self, x):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.tanh(xv)
        tv = _np.tanh(xv); out = tape.new_var(tv); xi = _i(x)
        def bw(g):
            dout = g[out.idx]
            if dout is not None: _ag(g, xi, dout * (1.0 - tv * tv))
        tape.record(bw, out.idx); return out
    def abs(self, x):
        xv = _v(x); tape = _t(x)
        if tape is None: return _np.abs(xv)
        out = tape.new_var(_np.abs(xv)); xi = _i(x)
        def bw(g):
            dout = g[out.idx]
            if dout is not None: _ag(g, xi, dout * _np.sign(xv))
        tape.record(bw, out.idx); return out

# ── NamedTuple wrapping/unwrapping ──
def _dx_wrap(tape, x):
    """Recursively wrap x in _DxVar. NamedTuples are wrapped field-by-field."""
    if isinstance(x, _np.ndarray) or _np.isscalar(x):
        return tape.new_var(x if isinstance(x, _np.ndarray) else float(x))
    if isinstance(x, tuple) and hasattr(type(x), '_fields'):
        return type(x)(**{f: _dx_wrap(tape, getattr(x, f)) for f in type(x)._fields})
    return x

def _dx_unwrap(x):
    """Recursively extract .val from _DxVar."""
    if isinstance(x, _DxVar): return x.val
    if isinstance(x, tuple) and hasattr(type(x), '_fields'):
        return type(x)(**{f: _dx_unwrap(getattr(x, f)) for f in type(x)._fields})
    return x

def _dx_extract_grads(tape, x):
    """Recursively extract gradients matching the structure of x."""
    grads = tape._grads
    if isinstance(x, _DxVar):
        g = grads[x.idx]
        return g if g is not None else (_np.zeros_like(x.val) if isinstance(x.val, _np.ndarray) else 0.0)
    if isinstance(x, tuple) and hasattr(type(x), '_fields'):
        return type(x)(**{f: _dx_extract_grads(tape, getattr(x, f)) for f in type(x)._fields})
    return x

def dx_grad(fn, argnums=0):
    """Compute gradient of fn w.r.t. argument at position argnums.
    Returns a function that, when called, returns the gradient."""
    def grad_fn(*args, **kwargs):
        global _dx_tape
        tape = _DxTape()
        old_tape = _dx_tape
        _dx_tape = tape
        # Wrap the target argument
        new_args = list(args)
        wrapped_arg = _dx_wrap(tape, args[argnums])
        new_args[argnums] = wrapped_arg
        # Intercept numpy
        import sys
        real_np = sys.modules.get('numpy', _np)
        _dx_np = _DxNumpy()
        sys.modules['numpy'] = _dx_np
        # Also patch the caller's `np` binding if it exists
        import types
        caller_frame = sys._getframe(1)
        had_np = 'np' in caller_frame.f_globals
        old_np_ref = caller_frame.f_globals.get('np')
        caller_frame.f_globals['np'] = _dx_np
        try:
            result = fn(*new_args, **kwargs)
            rv = result if isinstance(result, _DxVar) else tape.new_var(_v(result))
            tape._grads = tape.backward(rv.idx)
            return _dx_extract_grads(tape, wrapped_arg)
        finally:
            sys.modules['numpy'] = real_np
            if had_np:
                caller_frame.f_globals['np'] = old_np_ref
            elif 'np' in caller_frame.f_globals:
                caller_frame.f_globals['np'] = real_np
            _dx_tape = old_tape
    return grad_fn
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn emit(src: &str) -> String {
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        PythonEmitter::new().emit_module(&module)
    }

    fn emit_pytorch(src: &str) -> String {
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        PythonEmitter::with_dialect(Dialect::PyTorch).emit_module(&module)
    }

    fn emit_jax(src: &str) -> String {
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        PythonEmitter::with_dialect(Dialect::Jax).emit_module(&module)
    }

    #[test]
    fn test_simple_assignment() {
        let py = emit("x = 42");
        assert_eq!(py.trim(), "x = 42");
    }

    #[test]
    fn test_annotated_assignment() {
        let py = emit("x: int = 42");
        assert_eq!(py.trim(), "x: int = 42");
    }

    #[test]
    fn test_function_def() {
        let py = emit("def add(x: int, y: int) -> int:\n    return x + y");
        assert!(py.contains("def add(x: int, y: int) -> int:"));
        assert!(py.contains("return (x + y)"));
    }

    #[test]
    fn test_class_def() {
        let py = emit("class Point:\n    x: float = 0.0\n    y: float = 0.0");
        assert!(py.contains("class Point(NamedTuple)"), "value class should use NamedTuple: {py}");
        assert!(py.contains("x: float"), "field should be preserved: {py}");
    }

    #[test]
    fn test_for_loop() {
        let py = emit("for x in [1, 2, 3]:\n    print(x)");
        assert!(py.contains("for x in [1, 2, 3]:"));
        assert!(py.contains("print(x)"));
    }

    #[test]
    fn test_if_elif_else() {
        let py = emit("if x > 0:\n    y = 1\nelif x < 0:\n    y = -1\nelse:\n    y = 0");
        assert!(py.contains("if (x > 0):"));
        assert!(py.contains("elif (x < 0):"));
        assert!(py.contains("else:"));
    }

    #[test]
    fn test_import() {
        let py = emit("from numpy import array, zeros");
        assert_eq!(py.trim(), "from numpy import array, zeros");
    }

    #[test]
    fn test_list_comprehension() {
        let py = emit("result = [x * 2 for x in range(10) if x > 3]");
        assert!(py.contains("["));
        assert!(py.contains("for x in range(10)"));
        assert!(py.contains("if (x > 3)"));
    }

    #[test]
    fn test_lambda() {
        let py = emit("f = lambda x: x + 1");
        assert!(py.contains("lambda"), "got: {py}");
        assert!(py.contains("x + 1") || py.contains("(x + 1)"), "got: {py}");
    }

    #[test]
    fn test_roundtrip_identity() {
        let src = "import math";
        let py = emit(src);
        assert_eq!(py.trim(), src);
    }

    #[test]
    fn test_perform_lowering() {
        let py = emit("x = perform read()");
        assert!(py.contains("dx_perform"));
    }

    #[test]
    fn test_with_statement() {
        let py = emit("with open(\"f\") as f:\n    data = f.read()");
        assert!(py.contains("with open(\"f\") as f:"));
    }

    #[test]
    fn test_decorator() {
        let py = emit("@staticmethod\ndef foo():\n    pass");
        assert!(py.contains("@staticmethod"));
        assert!(py.contains("def foo():"));
    }

    // ── Framework-specific tests ──

    #[test]
    fn test_pytorch_value_class_namedtuple() {
        let py = emit_pytorch("class Net:\n    w1: Tensor[3, 4] = None\n    b1: Tensor[3] = None");
        assert!(py.contains("class Net(NamedTuple):"), "got: {py}");
        assert!(py.contains("w1: torch.Tensor"), "got: {py}");
        assert!(py.contains("def __sub__"), "got: {py}");
        assert!(py.contains("def __mul__"), "got: {py}");
    }

    #[test]
    fn test_pytorch_derivative() {
        let py = emit_pytorch("grads = d loss(net, x, y) / d net");
        assert!(py.contains("torch.func.grad(loss)(net, x, y)"), "got: {py}");
    }

    #[test]
    fn test_jax_derivative() {
        let py = emit_jax("grads = d loss(net, x, y) / d net");
        assert!(py.contains("jax.grad(loss)(net, x, y)"), "got: {py}");
    }

    #[test]
    fn test_pytorch_np_rewrite() {
        let py = emit_pytorch("x = np.exp(y)");
        assert!(py.contains("torch.exp(y)"), "got: {py}");
    }

    #[test]
    fn test_jax_np_rewrite() {
        let py = emit_jax("x = np.zeros(10)");
        assert!(py.contains("jnp.zeros(10)"), "got: {py}");
    }

    #[test]
    fn test_pytorch_tensor_type() {
        let py = emit_pytorch("def f(x: Tensor[128]) -> Tensor[128]:\n    return x");
        assert!(py.contains("x: torch.Tensor"), "got: {py}");
        assert!(py.contains("-> torch.Tensor"), "got: {py}");
    }

    #[test]
    fn test_jax_tensor_type() {
        let py = emit_jax("def f(x: Tensor[128]) -> Tensor[128]:\n    return x");
        assert!(py.contains("x: jnp.ndarray"), "got: {py}");
    }

    #[test]
    fn test_derivative_argnums() {
        // d f(a, b, c) / d b → grad(f, argnums=1)(a, b, c)
        let py = emit_jax("g = d f(a, b, c) / d b");
        assert!(py.contains("jax.grad(f, argnums=1)(a, b, c)"), "got: {py}");
    }

    #[test]
    fn test_derivative_lambda_fallback() {
        // d (x * x) / d x → grad(lambda x: (x * x))(x)
        let py = emit_jax("g = d (x * x) / d x");
        assert!(py.contains("jax.grad(lambda x: (x * x))(x)"), "got: {py}");
    }

    // ── Tensor wrapping / import stripping ──

    #[test]
    fn test_pytorch_np_array_to_tensor() {
        let py = emit_pytorch("x = np.array([1.0, 2.0])");
        assert!(py.contains("torch.tensor([1.0, 2.0])"), "got: {py}");
    }

    #[test]
    fn test_jax_np_array_to_jnp() {
        let py = emit_jax("x = np.array([1.0, 2.0])");
        assert!(py.contains("jnp.array([1.0, 2.0])"), "got: {py}");
    }

    #[test]
    fn test_jax_random_wrapped() {
        let py = emit_jax("w = np.random.randn(3, 4)");
        assert!(py.contains("jnp.array(np.random.randn(3, 4))"), "got: {py}");
    }

    #[test]
    fn test_pytorch_strips_numpy_import() {
        let py = emit_pytorch("import numpy as np\nx = 42");
        assert!(!py.contains("import numpy"), "got: {py}");
    }

    #[test]
    fn test_jax_has_numpy_in_preamble() {
        let py = emit_jax("x = 42");
        assert!(py.contains("import numpy as np"), "preamble should include numpy, got: {py}");
    }

    #[test]
    fn test_jax_dedupes_numpy_import() {
        let py = emit_jax("import numpy as np\nx = 42");
        let count = py.matches("import numpy as np").count();
        assert_eq!(count, 1, "should have exactly one numpy import, got {count} in: {py}");
    }

    // ── rewrite keyword tests ──

    #[test]
    fn test_rewrite_selects_pytorch_body() {
        let src = "def f(x):\n    return x + 1\n\nrewrite f(x) for pytorch:\n    return torch_f(x)\n\nrewrite f(x) for jax:\n    return jax_f(x)\n";
        let py = emit_pytorch(src);
        assert!(py.contains("return torch_f(x)"), "pytorch rewrite not applied: {py}");
        assert!(!py.contains("return (x + 1)"), "original body should not appear: {py}");
    }

    #[test]
    fn test_rewrite_selects_jax_body() {
        let src = "def f(x):\n    return x + 1\n\nrewrite f(x) for pytorch:\n    return torch_f(x)\n\nrewrite f(x) for jax:\n    return jax_f(x)\n";
        let py = emit_jax(src);
        assert!(py.contains("return jax_f(x)"), "jax rewrite not applied: {py}");
    }

    #[test]
    fn test_rewrite_fallback_to_original() {
        let src = "def f(x):\n    return x + 1\n\nrewrite f(x) for pytorch:\n    return torch_f(x)\n";
        let py = emit(src);
        assert!(py.contains("return (x + 1)"), "python should use original body: {py}");
        assert!(!py.contains("torch_f"), "pytorch rewrite should not appear for python: {py}");
    }

    #[test]
    fn test_rewrite_not_emitted_as_statement() {
        let src = "def f(x):\n    return x\n\nrewrite f(x) for pytorch:\n    return torch_f(x)\n";
        let py = emit_pytorch(src);
        assert!(!py.contains("rewrite"), "rewrite keyword should not appear in output: {py}");
    }

    // ── comptime if tests ──

    #[test]
    fn test_comptime_if_pytorch() {
        let src = "def f():\n    comptime if TARGET == \"pytorch\":\n        return 1\n    else:\n        return 2\n";
        let py = emit_pytorch(src);
        assert!(py.contains("return 1"), "pytorch branch should be emitted: {py}");
        assert!(!py.contains("return 2"), "else branch should be eliminated: {py}");
    }

    #[test]
    fn test_comptime_if_fallback() {
        let src = "def f():\n    comptime if TARGET == \"pytorch\":\n        return 1\n    else:\n        return 2\n";
        let py = emit(src);
        assert!(py.contains("return 2"), "else branch should be emitted for python: {py}");
        assert!(!py.contains("return 1"), "pytorch branch should be eliminated: {py}");
    }

    #[test]
    fn test_comptime_elif() {
        let src = "def f():\n    comptime if TARGET == \"pytorch\":\n        return 1\n    elif TARGET == \"jax\":\n        return 2\n    else:\n        return 3\n";
        let py = emit_jax(src);
        assert!(py.contains("return 2"), "jax branch should be emitted: {py}");
        assert!(!py.contains("return 1"), "pytorch branch should be eliminated: {py}");
        assert!(!py.contains("return 3"), "else branch should be eliminated: {py}");
    }

    #[test]
    fn test_comptime_not_emitted() {
        let src = "comptime if TARGET == \"pytorch\":\n    x = 1\nelse:\n    x = 2\n";
        let py = emit_pytorch(src);
        assert!(!py.contains("comptime"), "comptime keyword should not appear in output: {py}");
        assert!(!py.contains("TARGET"), "TARGET should not appear in output: {py}");
    }

    // ── MPS backend tests ──

    fn make_mps_emitter() -> PythonEmitter {
        let toml = include_str!("../../../backends/mps.toml");
        let mut config = crate::BackendConfig::from_str(toml).expect("parse mps.toml");
        // Disable rules file loading in tests (path won't resolve)
        config.backend.rules = None;
        PythonEmitter::with_config(config)
    }

    #[test]
    fn test_mps_transpile_preamble() {
        let src = "x = 1";
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        let py = make_mps_emitter().emit_module(&module);
        assert!(py.contains("torch.device('mps')"), "MPS device setup missing: {py}");
        assert!(py.contains("torch.randn = lambda"), "randn device wrapper missing: {py}");
    }

    #[test]
    fn test_mps_data_on_device() {
        let src = "(train_images, train_labels, test_images, test_labels) = load_mnist()";
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        let py = make_mps_emitter().emit_module(&module);
        assert!(py.contains(".to(device)"), "data should be moved to device: {py}");
    }

    // ── @compile_transform tests ──

    #[test]
    fn test_compile_transform_selects_pytorch() {
        let src = "\
def matmul(a, b):
    return a @ b

@compile_transform(target=\"pytorch\")
def matmul(a, b):
    return torch.matmul(a, b)

@compile_transform(target=\"jax\")
def matmul(a, b):
    return jnp.matmul(a, b)
";
        let py = emit_pytorch(src);
        assert!(py.contains("return torch.matmul(a, b)"), "pytorch transform not applied: {py}");
        assert!(!py.contains("return (a @ b)"), "original body should not appear: {py}");
        assert!(!py.contains("jnp.matmul"), "jax transform should not appear: {py}");
    }

    #[test]
    fn test_compile_transform_selects_jax() {
        let src = "\
def matmul(a, b):
    return a @ b

@compile_transform(target=\"pytorch\")
def matmul(a, b):
    return torch.matmul(a, b)

@compile_transform(target=\"jax\")
def matmul(a, b):
    return jnp.matmul(a, b)
";
        let py = emit_jax(src);
        assert!(py.contains("return jnp.matmul(a, b)"), "jax transform not applied: {py}");
        assert!(!py.contains("torch.matmul"), "pytorch transform should not appear: {py}");
    }

    #[test]
    fn test_compile_transform_unknown_target_skipped() {
        let src = "\
def relu(x):
    return max(x, 0)

@compile_transform(target=\"mlx\")
def relu(x):
    return mx.maximum(x, 0)
";
        let py = emit_pytorch(src);
        // mlx transform should be skipped entirely when emitting pytorch
        assert!(!py.contains("mx.maximum"), "mlx transform should not appear for pytorch: {py}");
        // original body should be preserved (no matching transform)
        assert!(py.contains("max(x, 0)"), "original body should be used: {py}");
    }

    #[test]
    fn test_compile_transform_fallback_to_original() {
        let src = "\
def f(x):
    return x + 1

@compile_transform(target=\"pytorch\")
def f(x):
    return torch_f(x)
";
        let py = emit(src);
        assert!(py.contains("return (x + 1)"), "python should use original body: {py}");
        assert!(!py.contains("torch_f"), "pytorch transform should not appear for python: {py}");
    }

    #[test]
    fn test_compile_transform_not_emitted_as_decorated() {
        let src = "\
def f(x):
    return x

@compile_transform(target=\"pytorch\")
def f(x):
    return torch_f(x)
";
        let py = emit_pytorch(src);
        assert!(!py.contains("compile_transform"), "decorator should not appear in output: {py}");
        assert!(!py.contains("@compile_transform"), "decorator should not appear in output: {py}");
    }

    // ── Source map tests ──

    fn emit_with_source_map(src: &str) -> String {
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        PythonEmitter::new().with_source_map(src.to_string()).emit_module(&module)
    }

    #[test]
    fn test_source_map_assignment() {
        let py = emit_with_source_map("x = 42");
        assert!(py.contains("# dx:1"), "should annotate line 1: {py}");
    }

    #[test]
    fn test_source_map_multiline() {
        let src = "x = 1\ny = 2\nz = 3";
        let py = emit_with_source_map(src);
        assert!(py.contains("x = 1  # dx:1"), "line 1: {py}");
        assert!(py.contains("y = 2  # dx:2"), "line 2: {py}");
        assert!(py.contains("z = 3  # dx:3"), "line 3: {py}");
    }

    #[test]
    fn test_source_map_function() {
        let src = "def f(x):\n    return x + 1";
        let py = emit_with_source_map(src);
        assert!(py.contains("def f(x):  # dx:1"), "def line: {py}");
        assert!(py.contains("# dx:2"), "return line: {py}");
    }

    #[test]
    fn test_source_map_for_loop() {
        let src = "for i in range(10):\n    print(i)";
        let py = emit_with_source_map(src);
        assert!(py.contains("for i in range(10):  # dx:1"), "for line: {py}");
        assert!(py.contains("# dx:2"), "body line: {py}");
    }

    #[test]
    fn test_source_map_disabled_by_default() {
        let py = emit("x = 42");
        assert!(!py.contains("# dx:"), "should not have source map by default: {py}");
    }

    // ── Effect handler generator tests ──

    #[test]
    fn test_with_perform_emits_generator() {
        let src = "with MyHandler():\n    x = perform IO.read(\"file.txt\")\n    print(x)";
        let py = emit(src);
        assert!(py.contains("def _effect_body_0():"), "should emit generator function: {py}");
        assert!(py.contains("_gen_0 = _effect_body_0()"), "should create generator: {py}");
        assert!(py.contains("_handler_0 = MyHandler()"), "should create handler: {py}");
        assert!(py.contains("(yield ('IO.read'"), "perform should become yield: {py}");
        assert!(py.contains("_handler_0.handle(_req_0)"), "should dispatch to handler: {py}");
        assert!(py.contains("except StopIteration"), "should catch StopIteration: {py}");
    }

    #[test]
    fn test_with_no_perform_stays_normal() {
        let src = "with open(\"f\") as f:\n    data = f.read()";
        let py = emit(src);
        assert!(py.contains("with open(\"f\") as f:"), "non-effectful with should stay as-is: {py}");
        assert!(!py.contains("_effect_body"), "should not emit generator: {py}");
    }

    #[test]
    fn test_perform_yield_with_args() {
        let src = "with H():\n    x = perform IO.write(\"path\", \"data\")";
        let py = emit(src);
        assert!(py.contains("(yield ('IO.write', \"path\", \"data\",))"), "should yield with all args: {py}");
    }

    #[test]
    fn test_perform_outside_handler_uses_dx_perform() {
        let src = "x = perform read()";
        let py = emit(src);
        assert!(py.contains("dx_perform("), "outside handler should use dx_perform: {py}");
        assert!(!py.contains("yield"), "should not yield outside handler: {py}");
    }

    #[test]
    fn test_with_named_handler_result() {
        let src = "with MyHandler() as result:\n    x = perform IO.read(\"f\")";
        let py = emit(src);
        assert!(py.contains("result = _e_0.value"), "named handler should capture result: {py}");
    }

    #[test]
    fn test_multiple_handlers_unique_ids() {
        let src = "with H1():\n    x = perform A.op()\nwith H2():\n    y = perform B.op()";
        let py = emit(src);
        assert!(py.contains("_effect_body_0"), "first handler body: {py}");
        assert!(py.contains("_effect_body_1"), "second handler body: {py}");
        assert!(py.contains("_gen_0"), "first generator: {py}");
        assert!(py.contains("_gen_1"), "second generator: {py}");
    }

    #[test]
    fn test_offset_to_line() {
        let src = "abc\ndef\nghi";
        assert_eq!(offset_to_line(src, 0), 1);
        assert_eq!(offset_to_line(src, 3), 1);  // newline char
        assert_eq!(offset_to_line(src, 4), 2);  // 'd'
        assert_eq!(offset_to_line(src, 8), 3);  // 'g'
    }

    #[test]
    fn test_fstring_format_spec() {
        let py = emit("x = 3.14159\nprint(f\"{x:.4f}\")");
        assert!(py.contains("f\"{x:.4f}\""), "format spec should be preserved: {py}");
    }

    #[test]
    fn test_fstring_format_spec_complex() {
        let py = emit("print(f\"{value:>10.2f}\")");
        assert!(py.contains("f\"{value:>10.2f}\""), "complex format spec should be preserved: {py}");
    }

    #[test]
    fn test_match_basic() {
        let py = emit("match command:\n    case \"quit\":\n        print(\"bye\")\n    case \"hello\":\n        print(\"hi\")");
        assert!(py.contains("match command:"), "match statement: {py}");
        assert!(py.contains("case \"quit\""), "case arm: {py}");
        assert!(py.contains("case \"hello\""), "case arm: {py}");
    }

    #[test]
    fn test_match_with_guard() {
        let py = emit("match x:\n    case n if n > 0:\n        print(\"pos\")\n    case _:\n        print(\"other\")");
        assert!(py.contains("case n if"), "guard: {py}");
        assert!(py.contains("case _"), "wildcard: {py}");
    }

    #[test]
    fn test_match_or_pattern() {
        let py = emit("match code:\n    case 200 | 201:\n        print(\"ok\")");
        assert!(py.contains("case") && py.contains("200 | 201"), "or pattern: {py}");
    }

    #[test]
    fn test_fstring_mixed_with_and_without_spec() {
        let py = emit("print(f\"loss={loss:.4f} epoch={ep}\")");
        assert!(py.contains("f\"loss={loss:.4f} epoch={ep}\""), "mixed f-string should work: {py}");
    }

    // ── Effect handler tests ──

    #[test]
    fn test_perform_emits_yield_tuple() {
        let py = emit("with handler:\n    x = perform IO.read(\"file.txt\")");
        assert!(py.contains("(yield ('IO.read', \"file.txt\",))"), "perform should yield tuple: {py}");
    }

    #[test]
    fn test_perform_no_args_tuple() {
        let py = emit("with handler:\n    x = perform Counter.inc()");
        assert!(py.contains("(yield ('Counter.inc',))"), "0-arg perform should yield proper tuple: {py}");
    }

    #[test]
    fn test_with_handler_generator_pattern() {
        let py = emit("with handler:\n    perform IO.log(\"hi\")");
        assert!(py.contains("def _effect_body_0():"), "should generate body function: {py}");
        assert!(py.contains("_handler_0 = handler"), "should create handler var: {py}");
        assert!(py.contains(".handle("), "should call handle: {py}");
        assert!(py.contains(".send("), "should call send: {py}");
    }

    #[test]
    fn test_with_handler_nonlocal_in_function() {
        let py = emit("def f():\n    with handler:\n        x = perform IO.get()");
        assert!(py.contains("nonlocal x"), "should use nonlocal inside function: {py}");
    }

    #[test]
    fn test_with_handler_global_at_module_level() {
        let py = emit("with handler:\n    x = perform IO.get()");
        assert!(py.contains("global x"), "should use global at module level: {py}");
    }

    // ── Multi-shot CPS effect tests ──

    #[test]
    fn test_multi_handler_cps_basic() {
        let py = emit("with multi Amb():\n    x = perform Amb.flip()\n    print(x)");
        assert!(py.contains("_handler_0 = Amb()"), "should create handler: {py}");
        assert!(py.contains("def _k_0(x):"), "should create continuation: {py}");
        assert!(py.contains("_handler_0.handle(('Amb.flip',), _k_0)"), "should call handle with continuation: {py}");
        assert!(!py.contains("yield"), "CPS should not use yield: {py}");
    }

    #[test]
    fn test_multi_handler_cps_two_performs() {
        let py = emit("with multi H():\n    x = perform H.a()\n    y = perform H.b()\n    print(x, y)");
        assert!(py.contains("def _k_0(x):"), "first continuation: {py}");
        assert!(py.contains("def _k_1(y):"), "nested continuation: {py}");
        assert!(py.contains("_handler_0.handle(('H.a',), _k_0)"), "outer handle call: {py}");
        assert!(py.contains("_handler_0.handle(('H.b',), _k_1)"), "inner handle call: {py}");
    }

    #[test]
    fn test_multi_handler_no_perform_stays_normal() {
        let py = emit("with multi handler:\n    x = 42");
        // No performs — should emit as regular with statement
        assert!(py.contains("with handler:"), "no-perform multi with should be normal: {py}");
    }

    // ── Type class tests ──

    #[test]
    fn test_typeclass_emits_dispatch() {
        let src = "class Show(a):\n    def show(x: a) -> str: ...\n\ninstance Show(int):\n    def show(x):\n        return str(x)";
        let py = emit(src);
        assert!(py.contains("def Show__show__int(x):"), "mangled function: {py}");
        assert!(py.contains("def show(x):"), "dispatch function: {py}");
        assert!(py.contains("isinstance(x, int)"), "isinstance check: {py}");
    }

    #[test]
    fn test_typeclass_bool_before_int() {
        let src = "class Show(a):\n    def show(x: a) -> str: ...\n\ninstance Show(int):\n    def show(x):\n        return str(x)\n\ninstance Show(bool):\n    def show(x):\n        return \"yes\" if x else \"no\"";
        let py = emit(src);
        let bool_pos = py.find("isinstance(x, bool)").unwrap();
        let int_pos = py.find("isinstance(x, int)").unwrap();
        assert!(bool_pos < int_pos, "bool should come before int in dispatch: {py}");
    }

    #[test]
    fn test_typeclass_multi_method() {
        let src = "class Eq(a):\n    def eq(x: a, y: a) -> bool: ...\n\ninstance Eq(int):\n    def eq(x, y):\n        return x == y";
        let py = emit(src);
        assert!(py.contains("def Eq__eq__int(x, y):"), "mangled with two params: {py}");
        assert!(py.contains("def eq(x, y):"), "dispatch with two params: {py}");
    }

    #[test]
    fn test_typeclass_no_instance_no_dispatch() {
        let src = "class Show(a):\n    def show(x: a) -> str: ...";
        let py = emit(src);
        assert!(!py.contains("def show"), "no dispatch without instances: {py}");
    }
}
