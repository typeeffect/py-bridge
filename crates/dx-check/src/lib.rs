//! Type checker — HM inference with effect rows and nat dimensions.
//!
//! Consumes UIR (from dx-parser), produces type assignments via
//! substitution-based unification.

pub mod error;
pub mod fresh;
pub mod subst;
pub mod unifier;
pub mod assignable;
pub mod env;
pub mod declare;
pub mod infer;
pub mod solver;
pub mod stubs;
pub mod pyi_parser;
pub mod file_inspect;

pub use infer::{Checker, CheckResult};
pub use error::TypeError;
