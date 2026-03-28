//! Type environment — lexical scoping for type bindings.

use std::collections::HashMap;
use dx_ir::types::*;
use dx_ir::uir;

/// Binding info — tracks mutability, annotation, finality, and type.
#[derive(Debug, Clone)]
pub struct Binding {
    pub ty: Type,
    pub mutable: bool,
    /// Whether this binding denotes a runtime-visible value.
    pub runtime_value: bool,
    /// Whether this binding has an explicit type annotation.
    pub annotated: bool,
    /// Whether this binding is `Final` (cannot be reassigned).
    pub is_final: bool,
    /// Full callable parameter metadata when this binding denotes a callable value
    /// whose `Type::Fun` is too lossy on its own.
    pub callable_params: Option<Vec<CallableParamBinding>>,
    /// Original function parameter kind when this binding comes from a function
    /// signature.
    pub param_kind: Option<uir::ParamKind>,
}

#[derive(Debug, Clone)]
pub struct CallableParamBinding {
    pub name: Option<String>,
    pub ty: Type,
    pub kind: uir::ParamKind,
    pub has_default: bool,
    pub paramspec_component: Option<bool>,
}

/// Type environment — stack of lexical scopes.
#[derive(Clone)]
pub struct TypeEnv {
    scopes: Vec<HashMap<String, Binding>>,
}

impl TypeEnv {
    pub fn new() -> Self {
        Self { scopes: vec![HashMap::new()] }
    }

    pub fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    pub fn current_scope_snapshot(&self) -> HashMap<String, Binding> {
        self.scopes.last().cloned().unwrap_or_default()
    }

    pub fn merge_into_current_scope(&mut self, bindings: HashMap<String, Binding>) {
        if let Some(scope) = self.scopes.last_mut() {
            for (name, binding) in bindings {
                if scope.get(&name).is_some_and(|existing| existing.is_final) {
                    continue;
                }
                scope.insert(name, binding);
            }
        }
    }

    pub fn bind(&mut self, name: String, ty: Type, mutable: bool) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding {
                ty,
                mutable,
                runtime_value: true,
                annotated: false,
                is_final: false,
                callable_params: None,
                param_kind: None,
            });
        }
    }

    pub fn bind_annotated(&mut self, name: String, ty: Type, mutable: bool) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding {
                ty,
                mutable,
                runtime_value: true,
                annotated: true,
                is_final: false,
                callable_params: None,
                param_kind: None,
            });
        }
    }

    pub fn bind_final(&mut self, name: String, ty: Type) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding {
                ty,
                mutable: false,
                runtime_value: true,
                annotated: true,
                is_final: true,
                callable_params: None,
                param_kind: None,
            });
        }
    }

    pub fn bind_with_callable_params(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        callable_params: Vec<CallableParamBinding>,
    ) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding {
                ty,
                mutable,
                runtime_value: true,
                annotated: false,
                is_final: false,
                callable_params: Some(callable_params),
                param_kind: None,
            });
        }
    }

    pub fn bind_annotated_with_callable_params(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        callable_params: Vec<CallableParamBinding>,
    ) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding {
                ty,
                mutable,
                runtime_value: true,
                annotated: true,
                is_final: false,
                callable_params: Some(callable_params),
                param_kind: None,
            });
        }
    }

    pub fn bind_param(&mut self, name: String, ty: Type, kind: uir::ParamKind, annotated: bool) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding {
                ty,
                mutable: false,
                runtime_value: true,
                annotated,
                is_final: false,
                callable_params: None,
                param_kind: Some(kind),
            });
        }
    }

    pub fn bind_type_param(&mut self, name: String, ty: Type) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding {
                ty,
                mutable: false,
                runtime_value: false,
                annotated: false,
                is_final: false,
                callable_params: None,
                param_kind: None,
            });
        }
    }

    pub fn lookup(&self, name: &str) -> Option<&Binding> {
        for scope in self.scopes.iter().rev() {
            if let Some(b) = scope.get(name) {
                return Some(b);
            }
        }
        None
    }

    pub fn lookup_outer(&self, name: &str) -> Option<&Binding> {
        if self.scopes.len() <= 1 {
            return None;
        }
        for scope in self.scopes[..self.scopes.len() - 1].iter().rev() {
            if let Some(b) = scope.get(name) {
                return Some(b);
            }
        }
        None
    }

    pub fn is_mutable(&self, name: &str) -> bool {
        self.lookup(name).map_or(false, |b| b.mutable)
    }
}

/// Type definition — field info for record types.
#[derive(Debug, Clone)]
pub struct TypeDef {
    pub name: String,
    pub type_params: Vec<String>,
    pub fields: Vec<FieldDef>,
    pub base_type: Option<Type>, // for value objects
}

#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: String,
    pub ty: Type,
    pub has_default: bool,
}

/// Effect definition registry.
#[derive(Debug, Clone)]
pub struct EffectDef {
    pub name: String,
    pub operations: Vec<EffectOpDef>,
}

#[derive(Debug, Clone)]
pub struct EffectOpDef {
    pub name: String,
    pub param_types: Vec<Type>,
    pub return_type: Type,
    pub effect_name: String,
}

/// Effect environment.
pub struct EffectEnv {
    effects: HashMap<String, EffectDef>,
    /// op_name → EffectOpDef (for fast lookup)
    ops: HashMap<String, EffectOpDef>,
}

impl EffectEnv {
    pub fn new() -> Self {
        Self { effects: HashMap::new(), ops: HashMap::new() }
    }

    pub fn register(&mut self, effect: EffectDef) {
        for op in &effect.operations {
            self.ops.insert(op.name.clone(), op.clone());
        }
        self.effects.insert(effect.name.clone(), effect);
    }

    pub fn lookup_effect(&self, name: &str) -> Option<&EffectDef> {
        self.effects.get(name)
    }

    pub fn lookup_op(&self, name: &str) -> Option<&EffectOpDef> {
        self.ops.get(name)
    }
}

/// Polymorphic type scheme: ∀ type_vars, nat_vars, effect_vars. body
#[derive(Debug, Clone)]
pub struct Scheme {
    pub type_vars: Vec<TypeVarId>,
    pub nat_vars: Vec<NatVarId>,
    pub effect_vars: Vec<EffectVarId>,
    pub body: Type,
}
