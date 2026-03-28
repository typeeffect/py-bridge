//! Type checking errors.

use dx_ir::Span;
use std::fmt;

#[derive(Debug)]
pub struct TypeError {
    pub kind: TypeErrorKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum TypeErrorKind {
    /// Two types could not be unified.
    Mismatch { expected: String, got: String },

    /// Arity mismatch in function call.
    ArityMismatch { expected: usize, got: usize },

    /// Unbound variable.
    UndefinedVariable(String),

    /// Unbound type name.
    UndefinedType(String),

    /// Infinite type: `a ~ List[a]`.
    InfiniteType,

    /// Unhandled effect.
    UnhandledEffect(String),

    /// Duplicate definition.
    Duplicate(String),

    /// Cannot reassign immutable binding.
    ImmutableReassign(String),

    /// General message.
    Other(String),
}

impl fmt::Display for TypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            TypeErrorKind::Mismatch { expected, got } => {
                write!(f, "type mismatch: expected {expected}, got {got}")
            }
            TypeErrorKind::ArityMismatch { expected, got } => {
                write!(f, "arity mismatch: expected {expected} arguments, got {got}")
            }
            TypeErrorKind::UndefinedVariable(name) => {
                write!(f, "undefined variable: {name}")
            }
            TypeErrorKind::UndefinedType(name) => {
                write!(f, "undefined type: {name}")
            }
            TypeErrorKind::InfiniteType => {
                write!(f, "infinite type (occurs check failed)")
            }
            TypeErrorKind::UnhandledEffect(label) => {
                write!(f, "unhandled effect: {label}")
            }
            TypeErrorKind::Duplicate(name) => {
                write!(f, "duplicate definition: {name}")
            }
            TypeErrorKind::ImmutableReassign(name) => {
                write!(f, "cannot reassign immutable binding: {name}")
            }
            TypeErrorKind::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for TypeError {}

impl TypeError {
    pub fn mismatch(expected: impl Into<String>, got: impl Into<String>, span: Span) -> Self {
        Self { kind: TypeErrorKind::Mismatch { expected: expected.into(), got: got.into() }, span }
    }

    pub fn undefined_var(name: impl Into<String>, span: Span) -> Self {
        Self { kind: TypeErrorKind::UndefinedVariable(name.into()), span }
    }

    pub fn arity(expected: usize, got: usize, span: Span) -> Self {
        Self { kind: TypeErrorKind::ArityMismatch { expected, got }, span }
    }

    pub fn infinite(span: Span) -> Self {
        Self { kind: TypeErrorKind::InfiniteType, span }
    }

    pub fn unhandled_effect(label: impl Into<String>, span: Span) -> Self {
        Self { kind: TypeErrorKind::UnhandledEffect(label.into()), span }
    }

    pub fn other(msg: impl Into<String>, span: Span) -> Self {
        Self { kind: TypeErrorKind::Other(msg.into()), span }
    }
}
