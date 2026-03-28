//! dx-wasm — WebAssembly bindings for the dx language playground.
//!
//! Exposes `transpile` and `check_only` to JavaScript via wasm-bindgen.

use serde::Serialize;
use wasm_bindgen::prelude::*;

// ── Diagnostic types ────────────────────────────────────────────────────────

#[derive(Serialize)]
pub struct Diagnostic {
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub severity: String,
    pub message: String,
}

#[derive(Serialize)]
pub struct TranspileResult {
    pub code: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize)]
pub struct CheckResult {
    pub diagnostics: Vec<Diagnostic>,
}

// ── Helpers ─────────────────────────────────────────────────────────────────

/// Convert a byte offset into 1-based (line, col).
fn offset_to_line_col(src: &str, offset: usize) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (i, ch) in src.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Check if a type error message describes a dimension mismatch
/// (numeric expected vs numeric got).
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

/// Build diagnostics from type-check errors.
fn errors_to_diagnostics(src: &str, errors: &[dx_check::TypeError]) -> Vec<Diagnostic> {
    errors
        .iter()
        .map(|err| {
            let msg = format!("{err}");
            let (line, col) = offset_to_line_col(src, err.span.start as usize);
            let (end_line, end_col) = offset_to_line_col(src, err.span.end as usize);
            let severity = if is_dimension_error(&msg) {
                "error"
            } else {
                "warning"
            };
            Diagnostic {
                line,
                col,
                end_line,
                end_col,
                severity: severity.to_string(),
                message: msg,
            }
        })
        .collect()
}

/// Run the lex+parse+check pipeline, returning (module, diagnostics).
/// If a panic occurs during parsing/checking, it is caught and converted
/// to an error diagnostic.
fn run_pipeline(
    source: &str,
) -> Result<(dx_ir::uir::Module, Vec<Diagnostic>), Vec<Diagnostic>> {
    // Parse
    let module = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let tokens = dx_parser::Lexer::new(source, 0).tokenize();
        dx_parser::Parser::new(tokens).parse_module()
    })) {
        Ok(m) => m,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "internal parser error".to_string()
            };
            return Err(vec![Diagnostic {
                line: 1,
                col: 1,
                end_line: 1,
                end_col: 1,
                severity: "error".to_string(),
                message: msg,
            }]);
        }
    };

    // Type-check
    let diagnostics =
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let tokens2 = dx_parser::Lexer::new(source, 0).tokenize();
            let module2 = dx_parser::Parser::new(tokens2).parse_module();
            dx_check::Checker::new().check_module(&module2)
        })) {
            Ok(result) => errors_to_diagnostics(source, &result.errors),
            Err(payload) => {
                let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "internal type-checker error".to_string()
                };
                vec![Diagnostic {
                    line: 1,
                    col: 1,
                    end_line: 1,
                    end_col: 1,
                    severity: "error".to_string(),
                    message: msg,
                }]
            }
        };

    Ok((module, diagnostics))
}

// ── Public WASM API ─────────────────────────────────────────────────────────

/// Transpile dx source to the given target language.
///
/// `target` must be one of: `"python"`, `"pytorch"`, `"jax"`.
///
/// Returns a JS object `{ code: string, diagnostics: [...] }`.
#[wasm_bindgen]
pub fn transpile(source: &str, target: &str) -> JsValue {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        transpile_inner(source, target)
    }));

    match result {
        Ok(r) => serde_wasm_bindgen::to_value(&r).unwrap_or(JsValue::NULL),
        Err(payload) => {
            let msg = panic_message(payload);
            let r = TranspileResult {
                code: String::new(),
                diagnostics: vec![Diagnostic {
                    line: 1,
                    col: 1,
                    end_line: 1,
                    end_col: 1,
                    severity: "error".to_string(),
                    message: msg,
                }],
            };
            serde_wasm_bindgen::to_value(&r).unwrap_or(JsValue::NULL)
        }
    }
}

/// Type-check dx source without emitting code (faster, for real-time typing).
///
/// Returns a JS object `{ diagnostics: [...] }`.
#[wasm_bindgen]
pub fn check_only(source: &str) -> JsValue {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_only_inner(source)
    }));

    match result {
        Ok(r) => serde_wasm_bindgen::to_value(&r).unwrap_or(JsValue::NULL),
        Err(payload) => {
            let msg = panic_message(payload);
            let r = CheckResult {
                diagnostics: vec![Diagnostic {
                    line: 1,
                    col: 1,
                    end_line: 1,
                    end_col: 1,
                    severity: "error".to_string(),
                    message: msg,
                }],
            };
            serde_wasm_bindgen::to_value(&r).unwrap_or(JsValue::NULL)
        }
    }
}

// ── Inner implementations ───────────────────────────────────────────────────

fn transpile_inner(source: &str, target: &str) -> TranspileResult {
    let (module, diagnostics) = match run_pipeline(source) {
        Ok(pair) => pair,
        Err(diags) => {
            return TranspileResult {
                code: String::new(),
                diagnostics: diags,
            };
        }
    };

    // Check if any dimension error exists — if so, skip emission.
    let has_dim_error = diagnostics
        .iter()
        .any(|d| d.severity == "error" && is_dimension_error(&d.message));

    let code = if has_dim_error {
        String::new()
    } else {
        let emitter = make_emitter(target);
        emitter.emit_module(&module)
    };

    TranspileResult { code, diagnostics }
}

fn check_only_inner(source: &str) -> CheckResult {
    let diagnostics = match run_pipeline(source) {
        Ok((_module, diags)) => diags,
        Err(diags) => diags,
    };
    CheckResult { diagnostics }
}

fn make_emitter(target: &str) -> dx_emit::PythonEmitter {
    match target {
        "pytorch" | "torch" => {
            dx_emit::PythonEmitter::with_dialect(dx_emit::python::Dialect::PyTorch)
        }
        "jax" => dx_emit::PythonEmitter::with_dialect(dx_emit::python::Dialect::Jax),
        _ => dx_emit::PythonEmitter::new(),
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "internal error (panic)".to_string()
    }
}
