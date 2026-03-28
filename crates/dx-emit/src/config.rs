//! Backend configuration — deserialized from TOML files.
//!
//! Each backend (pytorch, jax, etc.) is described by a TOML file
//! that specifies imports, rewrites, type mappings, and more.

use serde::Deserialize;
use std::collections::HashMap;

#[derive(Debug, Deserialize)]
pub struct BackendConfig {
    pub backend: BackendMeta,
    pub preamble: Preamble,
    #[serde(default)]
    pub member_rewrites: HashMap<String, String>,
    #[serde(default)]
    pub call_wrapping: CallWrapping,
    #[serde(default)]
    pub strip_imports: Vec<StripImport>,
    #[serde(default)]
    pub type_rewrites: HashMap<String, String>,
    pub derivative: DerivativeConfig,
    #[serde(default)]
    pub namedtuple_arithmetic: NamedTupleArithmetic,
    #[serde(default)]
    pub value_class: ValueClassConfig,
    #[serde(default)]
    pub jit: JitConfig,
    #[serde(default)]
    pub builtin_expansions: HashMap<String, BuiltinExpansion>,
    /// Function body rewrites: replace entire function body with target-optimized version
    #[serde(default)]
    pub function_rewrites: HashMap<String, FunctionRewrite>,
}

/// Replace a dx function body with a target-optimized implementation.
#[derive(Debug, Deserialize)]
pub struct FunctionRewrite {
    /// Lines of the replacement body (indented by emitter)
    pub body: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct BackendMeta {
    pub name: String,
    /// Optional path to a .dx/.py rules file with `rewrite` and `comptime if` statements.
    #[serde(default)]
    pub rules: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Preamble {
    pub imports: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CallWrapping {
    #[serde(default)]
    pub wrapper: String,
    #[serde(default)]
    pub patterns: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct StripImport {
    pub path: Vec<String>,
    pub alias: String,
}

#[derive(Debug, Deserialize)]
pub struct DerivativeConfig {
    pub grad_function: String,
    pub argnums_keyword: String,
}

#[derive(Debug, Deserialize)]
pub struct NamedTupleArithmetic {
    pub scalar_guard: String,
}

impl Default for NamedTupleArithmetic {
    fn default() -> Self {
        Self { scalar_guard: "not isinstance(other, tuple)".into() }
    }
}

/// Controls how dx value classes are emitted.
#[derive(Debug, Deserialize)]
pub struct ValueClassConfig {
    /// "namedtuple" (default) or "pytree" (plain class + pytree registration, torch.compile-safe)
    #[serde(default = "ValueClassConfig::default_style")]
    pub style: String,
}

impl ValueClassConfig {
    fn default_style() -> String { "namedtuple".into() }
}

impl Default for ValueClassConfig {
    fn default() -> Self {
        Self { style: "namedtuple".into() }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct JitConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub functions: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct BuiltinExpansion {
    #[serde(default)]
    pub comment: String,
    pub lines: Vec<String>,
}

impl BackendConfig {
    /// Load a backend config from a TOML string.
    pub fn from_str(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    /// Load a backend config from a file path.
    pub fn from_file(path: &str) -> Result<Self, String> {
        let contents = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {path}: {e}"))?;
        Self::from_str(&contents)
            .map_err(|e| format!("cannot parse {path}: {e}"))
    }

    /// Check if a call path should be wrapped.
    pub fn should_wrap_call(&self, path: &str) -> bool {
        !self.call_wrapping.wrapper.is_empty()
            && self.call_wrapping.patterns.iter().any(|p| p == path)
    }

    /// Check if an import should be stripped.
    pub fn should_strip_import(&self, path: &[String], alias: Option<&str>) -> bool {
        self.strip_imports.iter().any(|si| {
            si.path == path && alias == Some(si.alias.as_str())
        })
    }

    /// Get the JIT wrapper line for a function, if applicable.
    pub fn jit_wrap(&self, func_name: &str) -> Option<String> {
        if self.jit.enabled && self.jit.functions.iter().any(|f| f == func_name) {
            Some(self.jit.template.replace("{name}", func_name))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_pytorch_config() {
        let toml = include_str!("../../../backends/pytorch.toml");
        let cfg = BackendConfig::from_str(toml).expect("parse pytorch.toml");
        assert_eq!(cfg.backend.name, "pytorch");
        assert_eq!(cfg.member_rewrites.get("np.exp").unwrap(), "torch.exp");
        assert_eq!(cfg.derivative.grad_function, "torch.func.grad");
        assert!(cfg.jit.enabled);
        assert!(cfg.builtin_expansions.contains_key("load_mnist"));
    }

    #[test]
    fn test_parse_jax_config() {
        let toml = include_str!("../../../backends/jax.toml");
        let cfg = BackendConfig::from_str(toml).expect("parse jax.toml");
        assert_eq!(cfg.backend.name, "jax");
        assert_eq!(cfg.member_rewrites.get("np.exp").unwrap(), "jnp.exp");
        assert!(cfg.jit.enabled);
        assert_eq!(cfg.jit.functions, vec!["train_step"]);
        assert!(cfg.should_wrap_call("np.random.randn"));
        assert!(!cfg.should_wrap_call("np.exp"));
    }

    #[test]
    fn test_strip_import() {
        let toml = include_str!("../../../backends/pytorch.toml");
        let cfg = BackendConfig::from_str(toml).unwrap();
        assert!(cfg.should_strip_import(&["numpy".into()], Some("np")));
        assert!(!cfg.should_strip_import(&["torch".into()], Some("torch")));
    }

    #[test]
    fn test_jit_wrap() {
        let toml = include_str!("../../../backends/jax.toml");
        let cfg = BackendConfig::from_str(toml).unwrap();
        assert_eq!(cfg.jit_wrap("train_step"), Some("train_step = jit(train_step)".into()));
        assert_eq!(cfg.jit_wrap("forward"), None);
    }

    #[test]
    fn test_parse_mps_config() {
        let toml = include_str!("../../../backends/mps.toml");
        let cfg = BackendConfig::from_str(toml).expect("parse mps.toml");
        assert_eq!(cfg.backend.name, "mps");
        assert_eq!(cfg.backend.rules.as_deref(), Some("backends/mps_rules.dx"));
        assert!(cfg.jit.enabled);
        // MPS preamble sets up device
        assert!(cfg.preamble.imports.iter().any(|l| l.contains("mps")));
        // Data goes to device
        let mnist = cfg.builtin_expansions.get("load_mnist").unwrap();
        assert!(mnist.lines.iter().any(|l| l.contains(".to(device)")));
    }
}
