//! JAX emitter — transpiles UIR to JAX-flavored Python.
//!
//! Uses the unified PythonEmitter with Dialect::Jax:
//! - Value classes → NamedTuple with arithmetic operators
//! - `d expr / d var` → `jax.grad(f)(args...)`
//! - `np.*` → `jnp.*` (except np.random, kept as numpy)
//! - `Tensor[m, n]` → `jnp.ndarray`

use dx_ir::uir::*;
use crate::python::{PythonEmitter, Dialect};

pub struct JaxEmitter;

impl JaxEmitter {
    pub fn new() -> Self { Self }

    pub fn emit_module(self, module: &Module) -> String {
        PythonEmitter::with_dialect(Dialect::Jax).emit_module(module)
    }
}

pub fn emit_jax(module: &Module) -> String {
    JaxEmitter::new().emit_module(module)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit(src: &str) -> String {
        let tokens = dx_parser::Lexer::new(src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        JaxEmitter::new().emit_module(&module)
    }

    #[test]
    fn test_preamble() {
        let py = emit("x = 42");
        assert!(py.contains("import jax"));
        assert!(py.contains("import jax.numpy as jnp"));
        assert!(py.contains("from typing import NamedTuple"));
    }

    #[test]
    fn test_function_preserved() {
        let py = emit("def f(x):\n    return x + 1");
        assert!(py.contains("def f(x):"));
    }

    #[test]
    fn test_value_class() {
        let py = emit("class Net:\n    w1: Tensor[3, 4] = None\n    b1: Tensor[3] = None");
        assert!(py.contains("class Net(NamedTuple):"), "got: {py}");
        assert!(py.contains("jnp.ndarray"), "got: {py}");
    }

    #[test]
    fn test_derivative() {
        let py = emit("g = d loss(net, x, y) / d net");
        assert!(py.contains("jax.grad(loss)(net, x, y)"), "got: {py}");
    }

    #[test]
    fn test_np_rewrite() {
        let py = emit("y = np.exp(x)");
        assert!(py.contains("jnp.exp"), "got: {py}");
    }

    #[test]
    fn test_np_random_kept() {
        // np.random stays as numpy for JAX (different PRNG API)
        let py = emit("np.random.seed(42)");
        assert!(py.contains("np.random.seed"), "got: {py}");
    }
}
