//! Code emitter — transpiles UIR to target languages.

pub mod config;
pub mod python;
pub mod pytorch;
pub mod jax;
pub mod symdiff;

pub use config::BackendConfig;
pub use python::PythonEmitter;
pub use pytorch::PyTorchEmitter;
pub use jax::JaxEmitter;
