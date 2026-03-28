//! PyO3 bindings for the dx language toolchain.
//!
//! Exposes `check`, `transpile`, `parse`, and `lint` as a Python module
//! installable via `pip install dx-lang`.

// PyO3 0.22 macro-generated code triggers this on edition 2024; harmless.
#![allow(unsafe_op_in_unsafe_fn)]

use pyo3::prelude::*;
use pyo3::types::PyDict;

/// Convert a byte offset into (line, col) within `src`.
fn offset_to_line_col(src: &str, offset: u32) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (i, ch) in src.char_indices() {
        if i >= offset as usize {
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

/// Type-check dx source code.
///
/// Returns a list of diagnostic dicts, each with keys:
/// `line`, `col`, `message`, `severity`.
#[pyfunction]
fn check(py: Python<'_>, source: &str) -> PyResult<Vec<PyObject>> {
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let result = dx_check::Checker::new().check_module(&module);

    let mut diagnostics = Vec::new();
    for err in &result.errors {
        let (line, col) = offset_to_line_col(source, err.span.start);
        let dict = PyDict::new_bound(py);
        dict.set_item("line", line)?;
        dict.set_item("col", col)?;
        dict.set_item("message", format!("{err}"))?;
        dict.set_item("severity", "error")?;
        diagnostics.push(dict.unbind().into());
    }
    Ok(diagnostics)
}

/// Transpile dx source to a target language.
///
/// `target` can be `"python"` (default), `"pytorch"`, or `"jax"`.
/// Returns the transpiled source as a string.
#[pyfunction]
#[pyo3(signature = (source, target="python"))]
fn transpile(source: &str, target: &str) -> PyResult<String> {
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();

    let emitter = match target {
        "pytorch" | "torch" => {
            dx_emit::PythonEmitter::with_dialect(dx_emit::python::Dialect::PyTorch)
        }
        "jax" => dx_emit::PythonEmitter::with_dialect(dx_emit::python::Dialect::Jax),
        _ => dx_emit::PythonEmitter::new(),
    };
    let output = emitter.emit_module(&module);
    Ok(output)
}

/// Parse dx source and return the AST as a debug-formatted string.
#[pyfunction]
fn parse(source: &str) -> PyResult<String> {
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    Ok(format!("{:#?}", module))
}

/// Lint dx source code.
///
/// Returns a list of diagnostic dicts, each with keys:
/// `rule`, `line`, `col`, `message`, `severity`.
#[pyfunction]
fn lint(py: Python<'_>, source: &str) -> PyResult<Vec<PyObject>> {
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let result = dx_lint::lint(&module);

    let mut diagnostics = Vec::new();
    for diag in &result.diagnostics {
        let (line, col) = offset_to_line_col(source, diag.span.start);
        let sev = match diag.severity {
            dx_lint::Severity::Error => "error",
            dx_lint::Severity::Warning => "warning",
            dx_lint::Severity::Info => "info",
        };
        let dict = PyDict::new_bound(py);
        dict.set_item("rule", diag.rule)?;
        dict.set_item("line", line)?;
        dict.set_item("col", col)?;
        dict.set_item("message", &diag.message)?;
        dict.set_item("severity", sev)?;
        diagnostics.push(dict.unbind().into());
    }
    Ok(diagnostics)
}

/// dx language toolchain — type-checked Python superset for ML.
#[pymodule]
fn dx_lang(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(check, m)?)?;
    m.add_function(wrap_pyfunction!(transpile, m)?)?;
    m.add_function(wrap_pyfunction!(parse, m)?)?;
    m.add_function(wrap_pyfunction!(lint, m)?)?;
    m.add("__version__", "0.1.0")?;
    Ok(())
}
