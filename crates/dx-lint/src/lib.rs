//! dx-lint — static analysis / linting for dx source files.
//!
//! Walks the UIR AST and reports diagnostics for common issues.

pub mod rules;

use dx_ir::Span;

/// Result of linting a module.
pub struct LintResult {
    pub diagnostics: Vec<LintDiagnostic>,
}

/// A single lint diagnostic.
pub struct LintDiagnostic {
    /// Rule ID, e.g. "DX001".
    pub rule: &'static str,
    /// Human-readable message.
    pub message: String,
    /// Source location.
    pub span: Span,
    /// Severity level.
    pub severity: Severity,
    /// Optional auto-fix suggestion.
    pub fix: Option<Fix>,
}

/// Severity of a lint diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// Suggested fix for a diagnostic.
pub struct Fix {
    pub description: String,
    pub replacement: String,
    pub span: Span,
}

/// Lint a parsed module and return all diagnostics.
pub fn lint(module: &dx_ir::uir::Module) -> LintResult {
    let mut diagnostics = Vec::new();
    diagnostics.extend(rules::check_no_untyped_tensor(module));
    diagnostics.extend(rules::check_no_runtime_shape(module));
    diagnostics.extend(rules::check_unused_import(module));
    diagnostics.extend(rules::check_shadow_builtin(module));
    diagnostics.extend(rules::check_no_star_import(module));
    diagnostics.extend(rules::check_grad_non_differentiable(module));
    diagnostics.extend(rules::check_missing_return(module));
    diagnostics.extend(rules::check_unreachable_code(module));
    diagnostics.extend(rules::check_mutable_default(module));
    diagnostics.extend(rules::check_unused_variable(module));
    LintResult { diagnostics }
}

impl std::fmt::Display for LintDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        write!(f, "[{}] {}: {}", self.rule, sev, self.message)
    }
}
