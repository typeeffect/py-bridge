//! PyTorch emitter — transpiles UIR to PyTorch-flavored Python.
//!
//! Uses the unified PythonEmitter with Dialect::PyTorch:
//! - Value classes → NamedTuple with arithmetic operators
//! - `d expr / d var` → `torch.func.grad(f)(args...)`
//! - `np.*` → `torch.*`
//! - `Tensor[m, n]` → `torch.Tensor`

use dx_ir::uir::*;
use crate::python::{PythonEmitter, Dialect};

pub struct PyTorchEmitter;

impl PyTorchEmitter {
    pub fn new() -> Self { Self }

    pub fn emit_module(self, module: &Module) -> String {
        PythonEmitter::with_dialect(Dialect::PyTorch).emit_module(module)
    }
}

pub fn emit_pytorch(module: &Module) -> String {
    PyTorchEmitter::new().emit_module(module)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit(src: &str) -> String {
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        PyTorchEmitter::new().emit_module(&module)
    }

    #[test]
    fn test_preamble() {
        let py = emit("x = 42");
        assert!(py.contains("import torch\n"));
        assert!(py.contains("from typing import NamedTuple"));
    }

    #[test]
    fn test_matmul_preserved() {
        let py = emit("z = a @ b");
        assert!(py.contains("@"));
    }

    #[test]
    fn test_function_def() {
        let py = emit("def linear(x: Tensor[784, 128]) -> Tensor[128]:\n    return x @ w + b");
        assert!(py.contains("def linear"));
        assert!(py.contains("torch.Tensor"), "got: {py}");
        assert!(py.contains("@"));
    }

    #[test]
    fn test_value_class() {
        let py = emit("class Net:\n    w1: Tensor[3, 4] = None\n    b1: Tensor[3] = None");
        assert!(py.contains("class Net(NamedTuple):"), "got: {py}");
        assert!(py.contains("def __sub__"), "got: {py}");
    }

    #[test]
    fn test_derivative() {
        let py = emit("g = d loss(net, x, y) / d net");
        assert!(py.contains("torch.func.grad(loss)(net, x, y)"), "got: {py}");
    }

    #[test]
    fn test_np_rewrite() {
        let py = emit("y = np.exp(x)");
        assert!(py.contains("torch.exp"), "got: {py}");
        assert!(!py.contains("np.exp"), "got: {py}");
    }
}
