//! Type inference engine — HM inference with effects and dimensions.
//!
//! Processes UIR (untyped IR) and produces type assignments via
//! substitution-based unification.

mod narrowing;
mod overloads;
mod literals;
mod typeddict;
mod constructors;
mod constructors_core;
mod dataclasses;
mod protocols;
mod protocols_core;
mod generics;
mod enums;
mod imports;
mod control_flow;
mod callables;
mod calls;
mod calls_support;
mod calls_typeddict;
mod member_access;
mod indexing;
mod expr_support;
mod expr_core;
mod fundef;
mod classdef;
mod type_resolution;
mod stmt_basic;
mod stmt_assign;
mod stmt_decorated;
mod stmt_dispatch;
mod stmt_misc;
mod bindings;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use dx_ir::Span;
use dx_ir::types::*;
use dx_ir::uir::{
    self, Module, Stmt, StmtKind, Expr, ExprKind, BinOp, UnaryOp,
    TypeAnnot, TypeAnnotKind, CallableSyntax, NatOp, Param, FunDef, ClassDef, ClassKind,
    Pattern, FStringPart,
};

use crate::assignable;
use crate::declare::{GeneratorSigMeta, OverloadParamMeta, OverloadSigMeta};
use crate::error::{TypeError, TypeErrorKind};
use crate::fresh::FreshVars;
use crate::subst::Subst;
use crate::unifier::Unifier;
use crate::env::{self, CallableParamBinding, TypeEnv, TypeDef, FieldDef, EffectEnv, EffectOpDef};

/// Result of type checking a module.
pub struct CheckResult {
    pub subst: Subst,
    pub errors: Vec<TypeError>,
    /// Bindings discovered during type checking: (name, type, definition span).
    pub bindings: Vec<(String, Type, Span)>,
}

enum CallTarget {
    ClassConstructor {
        class_name: String,
        explicit_type_args: Option<Vec<Type>>,
    },
    ClassObject {
        class_name: String,
        explicit_type_args: Option<Vec<Type>>,
    },
    TypeVarClassObject {
        bound: Option<Type>,
    },
    Callable {
        qualified_name: Option<String>,
        func_ty: Type,
        func_resolved: Type,
    },
}

#[derive(Clone)]
struct LocalModuleExport {
    ty: Type,
    is_final: bool,
    is_deprecated: bool,
    overloads: Vec<Type>,
    overload_meta: Vec<OverloadSigMeta>,
}

#[derive(Clone)]
struct CallableSignature {
    params: Vec<CallableParam>,
    ret: Type,
}

#[derive(Clone)]
enum GeneratorContract {
    Sync {
        yield_ty: Type,
        send_ty: Type,
        return_ty: Type,
    },
    Async {
        yield_ty: Type,
        send_ty: Type,
    },
}

/// The inference engine.
pub struct Checker {
    pub subst: Subst,
    pub fresh: FreshVars,
    pub env: TypeEnv,
    pub effect_env: EffectEnv,
    pub type_defs: HashMap<String, TypeDef>,
    pub class_infos: HashMap<String, ClassInfo>,
    pub hierarchy: assignable::ClassHierarchy,
    /// class_name → set of Final field names
    pub final_fields: HashMap<String, Vec<String>>,
    /// function name → list of @overload Fun type signatures
    pub overloads: HashMap<String, Vec<Type>>,
    /// function name → metadata aligned with overload signatures
    pub overload_meta: HashMap<String, Vec<OverloadSigMeta>>,
    /// non-overload function signature metadata
    pub function_meta: HashMap<String, OverloadSigMeta>,
    /// qualified method signature metadata: `Class.method` -> sig meta
    pub method_meta: HashMap<String, OverloadSigMeta>,
    /// Registered TypeVar names: "T" → (TypeVarId, Kind)
    pub type_vars: HashMap<String, (TypeVarId, TypeVarKind)>,
    pub type_var_defs: HashMap<TypeVarId, TypeVarDef>,
    /// Ambient effect row for current scope.
    ambient_effect: Option<EffectRow>,
    /// Nesting depth of function scopes.
    function_depth: usize,
    /// Whether we're currently inside a class body (not a method)
    in_class_body: bool,
    /// Name of the class currently being checked (for self.field Final checks)
    current_class_name: Option<String>,
    /// Whether we're inside a method that is NOT __init__
    in_non_init_method: bool,
    /// class_name → list of method names defined in that class
    pub class_methods: HashMap<String, Vec<String>>,
    /// function name -> TypedDict name for `**kwargs: Unpack[TD]`
    pub kwargs_unpack_typedicts: HashMap<String, String>,
    /// qualified method name -> TypedDict name for `**kwargs: Unpack[TD]`
    pub method_kwargs_unpack_typedicts: HashMap<String, String>,
    /// Stack of current function-scope kwargs params bound from `Unpack[TypedDict]`
    kwargs_unpack_param_scopes: Vec<HashSet<String>>,
    /// Stack of ParamSpec names that are in scope for nested callable component use.
    paramspec_scopes: Vec<HashSet<String>>,
    /// Stack of value types and spans seen in `return` statements for the current function.
    function_return_value_types: Vec<Vec<(Type, Span)>>,
    /// Module-scoped TypeVar/ParamSpec/TypeVarTuple names declared by assignment.
    module_type_var_names: HashSet<String>,
    /// Module-scoped runtime names assigned later in the file.
    /// These are visible inside nested function scopes, but not at top level.
    module_runtime_names: HashSet<String>,
    /// Class-local generic parameter names currently in scope.
    class_generic_name_scopes: Vec<HashSet<String>>,
    /// Function-local generic parameter names currently in scope.
    function_generic_name_scopes: Vec<HashSet<String>>,
    /// Names assigned somewhere in each enclosing function body.
    /// Used for nested-function late binding visibility only.
    function_local_name_scopes: Vec<HashSet<String>>,
    /// Generic names from outer class/function scopes that nested class/function
    /// signatures must not capture implicitly.
    forbidden_generic_name_scopes: Vec<HashSet<String>>,
    /// Stack of branch-local TypedDict key-presence facts, e.g. `"v2" in kwargs`.
    typeddict_present_key_scopes: Vec<HashMap<String, HashSet<String>>>,
    /// Function-local names whose union type may be flow-sensitive and should
    /// not use the narrow `assert_type` union fast-path.
    assert_type_flow_sensitive_name_scopes: Vec<HashSet<String>>,
    /// Classes decorated with @final — cannot be subclassed
    pub final_classes: HashSet<String>,
    /// class_name → list of @final method names (cannot be overridden)
    pub final_methods: HashMap<String, Vec<String>>,
    /// class_name → number of generic type parameters (for arity checking)
    pub generic_param_count: HashMap<String, usize>,
    /// class_name → Vec of variances for its type params (for variance checking in inheritance)
    pub class_type_param_variance: HashMap<String, Vec<Variance>>,
    /// Type alias names that are already specialized (non-generic) and cannot be parameterized
    pub specialized_aliases: HashSet<String>,
    /// Names that are aliases for TypeAlias (e.g. `from typing import TypeAlias as TA`)
    pub type_alias_names: HashSet<String>,
    /// Names that are aliases for ClassVar (e.g. `from typing import ClassVar as CV`)
    pub classvar_names: HashSet<String>,
    /// Imported aliases for typing special forms (e.g. `from typing import Literal as L`).
    pub typing_special_form_aliases: HashMap<String, String>,
    /// Names decorated with `@dataclass_transform` or propagated from such providers.
    pub dataclass_transform_names: HashSet<String>,
    /// Runtime-visible names imported from deprecated symbols.
    pub deprecated_names: HashSet<String>,
    /// Names defined via `type X = expr` or `X: TypeAlias = expr` — cannot be called/accessed/subclassed
    pub type_alias_defs: HashSet<String>,
    /// Type aliases already executed in the current module walk, used for redeclaration checks.
    checked_type_alias_defs: HashSet<String>,
    /// First executed span for a `type` alias name, used to report both sides of a redeclaration.
    checked_type_alias_first_spans: HashMap<String, Span>,
    /// Alias bodies for type aliases the checker can resolve directly.
    pub type_alias_types: HashMap<String, Type>,
    /// Type parameters declared by alias objects like `TypeAliasType(...)`.
    pub alias_type_params: HashMap<String, Vec<TypeVarDef>>,
    /// Alias names whose body is semantically invalid and should not be accepted
    /// later as runtime-visible type expressions.
    pub invalid_type_aliases: HashSet<String>,
    /// Explicit type aliases whose body is an Annotated[...] form.
    /// These remain valid in type position but are not runtime class/type values.
    pub annotated_alias_names: HashSet<String>,
    /// Bidirectional type flow: expected type pushed down into sub-expressions.
    /// Set before inferring a value expression (e.g. annotated assignment, return, call arg).
    expected_type: Option<Type>,
    /// Used to avoid constructor-arity false positives when a constructor call
    /// appears only as the value operand of `assert_type(...)`.
    suppress_constructor_arity: bool,
    current_module_path: Option<PathBuf>,
    unsupported_enum_factory_names: HashSet<String>,
    postponed_annotations: bool,
    /// Names that are runtime-visible for evaluation-time annotation legality.
    /// The bool indicates whether the bound runtime value is a legal type expression.
    annotation_runtime_scopes: Vec<HashMap<String, bool>>,
    /// Top-level imported names known from declaration pass, keyed by binding name.
    /// The bool indicates whether the runtime value is legal in type position.
    decl_annotation_runtime_imports: HashMap<String, (bool, Span)>,
    module_alias_paths: HashMap<String, Vec<String>>,
    final_string_literals: HashMap<String, String>,
    pub errors: Vec<TypeError>,
    /// Bindings collected during checking: (name, type, span).
    pub bindings: Vec<(String, Type, Span)>,
}

impl Checker {
    fn type_statement_params_from_annot(annot: &TypeAnnot) -> Option<Vec<TypeVarDef>> {
        let args = match &annot.kind {
            TypeAnnotKind::Named(name) if name == "__TypeStatement" => return Some(vec![]),
            TypeAnnotKind::Subscript { name, args } if name == "__TypeStatement" => args,
            _ => return None,
        };
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            let (raw_name, upper_bound) = match &arg.kind {
                TypeAnnotKind::Named(raw_name) => (raw_name.as_str(), None),
                TypeAnnotKind::Subscript { name, args } if name == "__TypeParam" && args.len() == 2 => {
                    let TypeAnnotKind::Named(raw_name) = &args[0].kind else {
                        continue;
                    };
                    (raw_name.as_str(), Some(Box::new(Type::Unknown)))
                }
                _ => continue,
            };
            let (kind, name) = if let Some(rest) = raw_name.strip_prefix("**") {
                (TypeVarKind::ParamSpec, rest.to_string())
            } else if let Some(rest) = raw_name.strip_prefix('*') {
                (TypeVarKind::TypeVarTuple, rest.to_string())
            } else {
                (TypeVarKind::TypeVar, raw_name.to_string())
            };
            out.push(TypeVarDef {
                id: TypeVarId(0),
                name,
                kind,
                upper_bound,
                constraints: vec![],
                variance: Variance::Inferred,
                default: None,
            });
        }
        Some(out)
    }

    pub fn new() -> Self {
        let mut checker = Self {
            subst: Subst::new(),
            fresh: FreshVars::new(),
            env: TypeEnv::new(),
            effect_env: EffectEnv::new(),
            type_defs: HashMap::new(),
            class_infos: HashMap::new(),
            hierarchy: assignable::ClassHierarchy::new(),
            final_fields: HashMap::new(),
            overloads: HashMap::new(),
            overload_meta: HashMap::new(),
            function_meta: HashMap::new(),
            method_meta: HashMap::new(),
            type_vars: HashMap::new(),
            type_var_defs: HashMap::new(),
            ambient_effect: None,
            function_depth: 0,
            in_class_body: false,
            current_class_name: None,
            in_non_init_method: false,
            class_methods: HashMap::new(),
            kwargs_unpack_typedicts: HashMap::new(),
            method_kwargs_unpack_typedicts: HashMap::new(),
            kwargs_unpack_param_scopes: Vec::new(),
            paramspec_scopes: Vec::new(),
            function_return_value_types: Vec::new(),
            module_type_var_names: HashSet::new(),
            module_runtime_names: HashSet::new(),
            class_generic_name_scopes: Vec::new(),
            function_generic_name_scopes: Vec::new(),
            function_local_name_scopes: Vec::new(),
            forbidden_generic_name_scopes: Vec::new(),
            typeddict_present_key_scopes: Vec::new(),
            assert_type_flow_sensitive_name_scopes: Vec::new(),
            final_classes: HashSet::new(),
            final_methods: HashMap::new(),
            generic_param_count: HashMap::new(),
            class_type_param_variance: HashMap::new(),
            specialized_aliases: HashSet::new(),
            type_alias_names: {
                let mut s = HashSet::new();
                s.insert("TypeAlias".to_string());
                s
            },
            classvar_names: {
                let mut s = HashSet::new();
                s.insert("ClassVar".to_string());
                s
            },
            typing_special_form_aliases: HashMap::new(),
            dataclass_transform_names: HashSet::new(),
            deprecated_names: HashSet::new(),
            type_alias_defs: HashSet::new(),
            checked_type_alias_defs: HashSet::new(),
            checked_type_alias_first_spans: HashMap::new(),
            type_alias_types: HashMap::new(),
            alias_type_params: HashMap::new(),
            invalid_type_aliases: HashSet::new(),
            annotated_alias_names: HashSet::new(),
            expected_type: None,
            suppress_constructor_arity: false,
            current_module_path: None,
            unsupported_enum_factory_names: HashSet::new(),
            postponed_annotations: false,
            annotation_runtime_scopes: vec![HashMap::new()],
            decl_annotation_runtime_imports: HashMap::new(),
            module_alias_paths: HashMap::new(),
            final_string_literals: HashMap::new(),
            errors: Vec::new(),
            bindings: Vec::new(),
        };
        checker.register_builtins();
        checker
    }

    pub fn with_module_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.current_module_path = Some(path.into());
        self
    }

    fn should_report_expr_error(err: &TypeError) -> bool {
        match &err.kind {
            TypeErrorKind::ArityMismatch { .. } => true,
            TypeErrorKind::Other(msg)
                if msg.contains("has no attribute")
                    || msg.contains("cannot access attribute")
                    || msg.contains("cannot access unknown key")
                    || msg.contains("may not be present")
                    || msg.contains("not callable")
                    || msg.contains("no matching overload")
                    || msg.contains("too few type arguments")
                    || msg.contains("too many type arguments")
                    || msg.contains("cannot unpack TypeVarTuple")
                    || msg.contains("not generic and cannot be parameterized")
                    || msg.contains("expected ")
                    || msg.contains("TypedDict keys must be string literals")
                    || msg.contains("not a valid argument to type[]")
                    || msg.contains("Annotated is not callable")
                    || msg.contains("tuple index out of range") =>
            {
                true
            }
            _ => false,
        }
    }

    fn push_annotation_runtime_scope(&mut self) {
        self.annotation_runtime_scopes.push(HashMap::new());
    }

    fn pop_annotation_runtime_scope(&mut self) {
        self.annotation_runtime_scopes.pop();
    }

    fn bind_annotation_runtime_name(&mut self, name: String, type_like: bool) {
        if let Some(scope) = self.annotation_runtime_scopes.last_mut() {
            scope.insert(name, type_like);
        }
    }

    fn lookup_annotation_runtime_name(&self, name: &str) -> Option<bool> {
        for scope in self.annotation_runtime_scopes.iter().rev() {
            if let Some(kind) = scope.get(name) {
                return Some(*kind);
            }
        }
        None
    }

    fn lookup_decl_annotation_runtime_name(&self, name: &str, report_span: Span) -> Option<bool> {
        self.decl_annotation_runtime_imports.get(name).and_then(|(type_like, decl_span)| {
            if decl_span.start <= report_span.start {
                Some(*type_like)
            } else {
                None
            }
        })
    }

    fn annot_runtime_builtin_name(name: &str) -> bool {
        matches!(
            name,
            "int"
                | "float"
                | "complex"
                | "bool"
                | "str"
                | "bytes"
                | "None"
                | "NoneType"
                | "Any"
                | "Never"
                | "NoReturn"
                | "object"
                | "list"
                | "dict"
                | "tuple"
                | "set"
                | "frozenset"
                | "type"
                | "Type"
                | "TypeForm"
                | "Optional"
                | "Union"
                | "Callable"
                | "Literal"
                | "Final"
                | "ClassVar"
                | "Annotated"
                | "Mapping"
                | "MutableMapping"
                | "Sequence"
                | "Iterable"
                | "Iterator"
                | "Generator"
                | "Protocol"
                | "Tensor"
                | "Self"
        )
    }

    fn push_assert_type_flow_sensitive_scope(&mut self) {
        self.assert_type_flow_sensitive_name_scopes.push(HashSet::new());
    }

    fn pop_assert_type_flow_sensitive_scope(&mut self) {
        self.assert_type_flow_sensitive_name_scopes.pop();
    }

    fn mark_assert_type_flow_sensitive_name(&mut self, name: &str) {
        if let Some(scope) = self.assert_type_flow_sensitive_name_scopes.last_mut() {
            scope.insert(name.to_string());
        }
    }

    fn assert_type_name_is_flow_sensitive(&self, name: &str) -> bool {
        self.assert_type_flow_sensitive_name_scopes
            .iter()
            .rev()
            .any(|scope| scope.contains(name))
    }

    fn annot_name_resolves_to_type_expr(&self, name: &str) -> bool {
        Self::annot_runtime_builtin_name(name)
            || self.type_vars.contains_key(name)
            || self.class_infos.contains_key(name)
            || self.type_defs.contains_key(name)
            || self.type_alias_types.contains_key(name)
            || self.type_alias_defs.contains(name)
            || self.lookup_annotation_runtime_name(name) == Some(true)
    }

    fn annotated_type_arg_is_valid(&self, annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                !matches!(name.as_str(), "True" | "False") && self.annot_name_resolves_to_type_expr(name)
            }
            TypeAnnotKind::StringExpr(text) => self.parse_string_type_expr(text).is_some(),
            TypeAnnotKind::Subscript { name, args } => {
                if args.is_empty() {
                    return false;
                }
                match self.canonical_typing_name(name) {
                    "Annotated" => self.annotated_type_arg_is_valid(&args[0]),
                    "Required" | "NotRequired" | "ReadOnly" | "ClassVar" | "Final" => {
                        args.len() == 1 && self.annotated_type_arg_is_valid(&args[0])
                    }
                    "Literal" => args.iter().all(|arg| self.validate_literal_arg(arg).is_ok()),
                    "Callable" => {
                        if args.len() != 2 {
                            return false;
                        }
                        let params_ok = match &args[0].kind {
                            TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis => true,
                            TypeAnnotKind::TypeList(items) => {
                                items.iter().all(|item| self.annotated_type_arg_is_valid(item))
                            }
                            TypeAnnotKind::Named(name) => self.paramspec_name_from_annot(&args[0]).is_some()
                                || Self::callable_paramspec_bare_name_allowed(name),
                            TypeAnnotKind::Subscript { name, .. } if name == "Concatenate" => true,
                            _ => false,
                        };
                        params_ok && self.annotated_type_arg_is_valid(&args[1])
                    }
                    "tuple" | "Tuple" => {
                        if args.len() == 2 && matches!(args[1].kind, TypeAnnotKind::Ellipsis) {
                            self.annotated_type_arg_is_valid(&args[0])
                        } else {
                            args.iter().all(|arg| self.annotated_type_arg_is_valid(arg))
                        }
                    }
                    _ => {
                        self.annot_name_resolves_to_type_expr(name)
                            && args.iter().all(|arg| self.annotated_type_arg_is_valid(arg))
                    }
                }
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                !items.is_empty()
                    && !matches!(annot.kind, TypeAnnotKind::TypeList(_))
                    && items.iter().all(|item| self.annotated_type_arg_is_valid(item))
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.annotated_type_arg_is_valid(inner)
            }
            TypeAnnotKind::Callable { params, ret, syntax } => {
                let params_ok = match syntax {
                    CallableSyntax::ParamList => params.iter().all(|param| self.annotated_type_arg_is_valid(param)),
                    CallableSyntax::Ellipsis => true,
                    CallableSyntax::ParamSpec => params.first().is_some_and(|param| {
                        self.paramspec_name_from_annot(param).is_some()
                            || matches!(&param.kind, TypeAnnotKind::Ellipsis)
                            || matches!(&param.kind, TypeAnnotKind::Subscript { name, .. } if name == "Concatenate")
                    }),
                };
                params_ok && self.annotated_type_arg_is_valid(ret)
            }
            TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => false,
        }
    }

    pub(super) fn canonical_typing_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.typing_special_form_aliases
            .get(name)
            .map(String::as_str)
            .unwrap_or(name)
    }

    fn qualified_safe_annotation_name_suffix<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        let rest = self.qualified_typing_name_suffix(name)?;
        if matches!(
            rest,
            "Any"
                | "Literal"
                | "LiteralString"
                | "NoReturn"
                | "Self"
                | "Iterable"
                | "Iterator"
                | "AsyncIterable"
                | "Sequence"
                | "Mapping"
                | "MutableMapping"
                | "Collection"
                | "Reversible"
        ) {
            return Some(rest);
        }
        None
    }

    fn qualified_typing_name_suffix<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        for prefix in ["typing.", "typing_extensions.", "collections.abc.", "collections."] {
            if let Some(rest) = name.strip_prefix(prefix) {
                return Some(rest);
            }
        }
        let (alias, rest) = name.split_once('.')?;
        let path = self.module_alias_paths.get(alias)?;
        match path.as_slice() {
            [module] if matches!(module.as_str(), "typing" | "typing_extensions" | "collections") => {
                Some(rest)
            }
            [head, tail] if head == "collections" && tail == "abc" => Some(rest),
            _ => None,
        }
    }

    fn expr_is_annotated_type_value(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => name == "Annotated" || self.annotated_alias_names.contains(name),
            ExprKind::Index { obj, .. } => matches!(&obj.kind, ExprKind::Ident(name) if name == "Annotated"),
            _ => false,
        }
    }

    fn runtime_annotated_value_type(&self, expr: &Expr) -> Type {
        let name = match &expr.kind {
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Index { obj, .. } => match &obj.kind {
                ExprKind::Ident(name) => name.clone(),
                _ => "Annotated".to_string(),
            },
            _ => "Annotated".to_string(),
        };
        Type::Record { name, fields: vec![] }
    }

    fn validate_runtime_annotation_visibility(&mut self, annot: &TypeAnnot) {
        if self.postponed_annotations {
            return;
        }
        self.validate_runtime_annotation_visibility_inner(annot, annot.span);
    }

    fn validate_annotation_expr_form(&mut self, annot: &TypeAnnot) {
        match &annot.kind {
            TypeAnnotKind::Named(name) if name == "Generic" => {
                self.errors.push(TypeError::other("Generic is only valid as a base class", annot.span));
            }
            TypeAnnotKind::Subscript { name, .. } if name == "Generic" => {
                self.errors.push(TypeError::other("Generic is only valid as a base class", annot.span));
            }
            TypeAnnotKind::Named(name) if matches!(name.as_str(), "True" | "False") => {
                self.errors.push(TypeError::other("invalid type expression", annot.span));
            }
            TypeAnnotKind::Unknown
            | TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid => {
                self.errors.push(TypeError::other("invalid type expression", annot.span));
            }
            TypeAnnotKind::TypeList(_) => {
                self.errors.push(TypeError::other("invalid type expression", annot.span));
            }
            _ => {}
        }
    }

    fn validate_runtime_annotation_visibility_inner(&mut self, annot: &TypeAnnot, report_span: Span) {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                if self.current_class_name.as_deref() == Some(name.as_str()) && self.in_class_body {
                    self.errors.push(TypeError::other(
                        "forward reference requires quotes in this annotation context",
                        report_span,
                    ));
                    return;
                }
                let runtime_binding = match (
                    self.lookup_annotation_runtime_name(name),
                    self.lookup_decl_annotation_runtime_name(name, report_span),
                ) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (None, None) => None,
                };
                match runtime_binding {
                    Some(true) => {}
                    Some(false) => {
                        self.errors.push(TypeError::other(
                            "annotation refers to a local name that is not a legal type expression",
                            report_span,
                        ));
                        return;
                    }
                    None => {
                        if Self::annot_runtime_builtin_name(name) || self.type_vars.contains_key(name.as_str()) {
                            return;
                        }
                        if self.class_infos.contains_key(name)
                            || self.type_defs.contains_key(name)
                            || self.type_alias_types.contains_key(name)
                            || self.type_alias_defs.contains(name)
                        {
                            self.errors.push(TypeError::other(
                                "forward reference requires quotes in this annotation context",
                                report_span,
                            ));
                        }
                    }
                }
                if Self::annot_runtime_builtin_name(name) || self.type_vars.contains_key(name.as_str()) {
                    return;
                }
            }
            TypeAnnotKind::StringExpr(_) => {}
            TypeAnnotKind::Subscript { name, args } => {
                let base = TypeAnnot {
                    kind: TypeAnnotKind::Named(name.clone()),
                    span: annot.span,
                };
                self.validate_runtime_annotation_visibility_inner(&base, report_span);
                match self.canonical_typing_name(name) {
                    // Annotated metadata positions hold arbitrary runtime values, not type expressions.
                    "Annotated" => {
                        if let Some(inner) = args.first() {
                            self.validate_runtime_annotation_visibility_inner(inner, report_span);
                        }
                    }
                    _ => {
                        for arg in args {
                            self.validate_runtime_annotation_visibility_inner(arg, report_span);
                        }
                    }
                }
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                for item in items {
                    self.validate_runtime_annotation_visibility_inner(item, report_span);
                }
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.validate_runtime_annotation_visibility_inner(inner, report_span);
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                for param in params {
                    self.validate_runtime_annotation_visibility_inner(param, report_span);
                }
                self.validate_runtime_annotation_visibility_inner(ret, report_span);
            }
            TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => {}
        }
    }

    fn runtime_binding_type_like_for_assign(&self, type_annot: Option<&TypeAnnot>, value: &Expr, span: Span) -> bool {
        if let Some(annot) = type_annot {
            if matches!(&annot.kind, TypeAnnotKind::Named(name)
                if name == "TypeAlias" || self.type_alias_names.contains(name.as_str()))
                || Self::type_statement_params_from_annot(annot).is_some()
            {
                return self.is_valid_type_alias_expr_in_scope(value);
            }
        }
        if let ExprKind::Call { func, .. } = &value.kind {
            let is_typevar_factory = match &func.kind {
                ExprKind::Ident(name) => matches!(name.as_str(), "TypeVar" | "TypeVarTuple"),
                ExprKind::Member { field, .. } => matches!(field.as_str(), "TypeVar" | "TypeVarTuple"),
                _ => false,
            };
            if is_typevar_factory {
                return true;
            }
        }
        if type_annot.is_none() && matches!(value.kind, ExprKind::Str(_)) {
            return false;
        }
        if matches!(value.kind, ExprKind::None) && value.span == span {
            return false;
        }
        if self.is_valid_type_alias_expr_in_scope(value) {
            return true;
        }
        self.expr_as_type(value).is_some()
            || matches!(
                &value.kind,
                ExprKind::Call { func, .. }
                    if matches!(&func.kind, ExprKind::Ident(name)
                        if matches!(name.as_str(), "NewType" | "TypedDict" | "NamedTuple" | "namedtuple" | "TypeAliasType"))
            )
    }

    fn is_valid_type_alias_expr_in_scope(&self, expr: &Expr) -> bool {
        if !Self::is_valid_type_alias_expr(expr) {
            return false;
        }
        match &expr.kind {
            ExprKind::Tuple(_) => false,
            ExprKind::Ident(name) => match self.lookup_annotation_runtime_name(name) {
                Some(false) => false,
                _ => true,
            },
            _ => true,
        }
    }

    fn collect_typevar_names_in_expr(&self, expr: &Expr, out: &mut HashSet<String>) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if self.type_vars.contains_key(name) {
                    out.insert(name.clone());
                }
            }
            ExprKind::Index { obj, index } => {
                self.collect_typevar_names_in_expr(obj, out);
                self.collect_typevar_names_in_expr(index, out);
            }
            ExprKind::Tuple(items)
            | ExprKind::List(items)
            | ExprKind::Set(items) => {
                for item in items {
                    self.collect_typevar_names_in_expr(item, out);
                }
            }
            ExprKind::Dict(items) => {
                for (k, v) in items {
                    self.collect_typevar_names_in_expr(k, out);
                    self.collect_typevar_names_in_expr(v, out);
                }
            }
            ExprKind::BinOp { left, right, .. } => {
                self.collect_typevar_names_in_expr(left, out);
                self.collect_typevar_names_in_expr(right, out);
            }
            ExprKind::Member { obj, .. }
            | ExprKind::Starred(obj)
            | ExprKind::UnaryOp { operand: obj, .. } => {
                self.collect_typevar_names_in_expr(obj, out);
            }
            ExprKind::Call { func, args, kwargs } => {
                self.collect_typevar_names_in_expr(func, out);
                for arg in args {
                    self.collect_typevar_names_in_expr(arg, out);
                }
                for (_, arg) in kwargs {
                    self.collect_typevar_names_in_expr(arg, out);
                }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                self.collect_typevar_names_in_expr(cond, out);
                self.collect_typevar_names_in_expr(then_expr, out);
                self.collect_typevar_names_in_expr(else_expr, out);
            }
            ExprKind::FString(parts) => {
                for part in parts {
                    match part {
                        FStringPart::Expr(expr) | FStringPart::ExprWithSpec(expr, _) => {
                            self.collect_typevar_names_in_expr(expr, out);
                        }
                        FStringPart::Literal(_) => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn annot_contains_self(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => name == "Self",
            TypeAnnotKind::StringExpr(text) => Self::string_type_expr_contains_named_type_param(
                text,
                &HashSet::from(["Self"]),
            ),
            TypeAnnotKind::Subscript { name, args } => {
                name == "Self" || args.iter().any(Self::annot_contains_self)
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                items.iter().any(Self::annot_contains_self)
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                Self::annot_contains_self(inner)
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                params.iter().any(Self::annot_contains_self) || Self::annot_contains_self(ret)
            }
            _ => false,
        }
    }

    fn annot_contains_subscripted_self(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Subscript { name, .. } if name == "Self" => true,
            TypeAnnotKind::Subscript { args, .. } => {
                args.iter().any(Self::annot_contains_subscripted_self)
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                items.iter().any(Self::annot_contains_subscripted_self)
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                Self::annot_contains_subscripted_self(inner)
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                params.iter().any(Self::annot_contains_subscripted_self)
                    || Self::annot_contains_subscripted_self(ret)
            }
            _ => false,
        }
    }

    fn annot_is_self_binding_type(annot: &TypeAnnot, class_name: &str) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => name == "Self" || name == class_name,
            TypeAnnotKind::StringExpr(text) => {
                let params = HashSet::from(["Self", class_name]);
                Self::string_type_expr_contains_named_type_param(text, &params)
            }
            TypeAnnotKind::Subscript { name, args }
                if matches!(name.as_str(), "type" | "Type") && args.len() == 1 =>
            {
                Self::annot_is_self_binding_type(&args[0], class_name)
            }
            _ => false,
        }
    }

    fn expr_type_context_contains_name(expr: &Expr, target: &str) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => name == target,
            ExprKind::Index { obj, index } => {
                Self::expr_type_context_contains_name(obj, target)
                    || Self::expr_type_context_contains_name(index, target)
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Set(items) => {
                items.iter().any(|item| Self::expr_type_context_contains_name(item, target))
            }
            ExprKind::Dict(items) => items.iter().any(|(k, v)| {
                Self::expr_type_context_contains_name(k, target)
                    || Self::expr_type_context_contains_name(v, target)
            }),
            ExprKind::BinOp { left, right, .. } => {
                Self::expr_type_context_contains_name(left, target)
                    || Self::expr_type_context_contains_name(right, target)
            }
            ExprKind::Member { obj, .. } | ExprKind::Starred(obj) => {
                Self::expr_type_context_contains_name(obj, target)
            }
            ExprKind::Call { func, args, kwargs } => {
                Self::expr_type_context_contains_name(func, target)
                    || args.iter().any(|arg| Self::expr_type_context_contains_name(arg, target))
                    || kwargs
                        .iter()
                        .any(|(_, arg)| Self::expr_type_context_contains_name(arg, target))
            }
            _ => false,
        }
    }

    fn current_class_is_metaclass(&self) -> bool {
        self.current_class_name
            .as_ref()
            .and_then(|name| self.class_infos.get(name))
            .is_some_and(|info| info.bases.iter().any(|base| base == "type"))
    }

    fn current_method_self_context(&self, fun: &FunDef) -> (bool, bool, bool) {
        let Some(class_name) = &self.current_class_name else {
            return (false, false, false);
        };
        let is_metaclass = self.current_class_is_metaclass();
        let (is_static, is_classmethod) = self
            .class_infos
            .get(class_name)
            .and_then(|info| info.methods.get(&fun.name))
            .map(|member| (member.is_static, member.is_classmethod))
            .unwrap_or((false, false));
        (is_static, is_classmethod, is_metaclass)
    }

    fn builtin_generic_variances(name: &str) -> Option<Vec<Variance>> {
        match name {
            "Sequence" | "Iterator" | "Iterable" => Some(vec![Variance::Covariant]),
            "list" | "List" | "MutableSequence" | "set" | "Set" | "MutableSet" => {
                Some(vec![Variance::Invariant])
            }
            "dict" | "Dict" | "Mapping" | "MutableMapping" => {
                Some(vec![Variance::Invariant, Variance::Invariant])
            }
            _ => None,
        }
    }

    fn merge_variance_use(existing: Variance, new_use: Variance) -> Variance {
        match (existing, new_use) {
            (Variance::Inferred, x) | (x, Variance::Inferred) => x,
            (Variance::Invariant, _) | (_, Variance::Invariant) => Variance::Invariant,
            (Variance::Covariant, Variance::Covariant) => Variance::Covariant,
            (Variance::Contravariant, Variance::Contravariant) => Variance::Contravariant,
            _ => Variance::Invariant,
        }
    }

    fn infer_class_variances_from_body(&self, class: &ClassDef) -> Vec<Variance> {
        let class_info = self.class_infos.get(&class.name);
        let mut param_names: Vec<String> = if !class.type_params.is_empty() {
            class.type_params
                .iter()
                .map(|tp| tp.trim_start_matches('*').trim_start_matches('*').to_string())
                .collect()
        } else if let Some(class_info) = class_info.filter(|info| !info.type_params.is_empty()) {
            class_info.type_params.iter().map(|tp| tp.name.clone()).collect()
        } else {
            Vec::new()
        };
        if param_names.is_empty() {
            for base in &class.bases {
                let ExprKind::Index { obj, index } = &base.kind else { continue };
                let ExprKind::Ident(base_name) = &obj.kind else { continue };
                if base_name != "Generic" { continue; }
                let args: Vec<&Expr> = match &index.kind {
                    ExprKind::Tuple(items) => items.iter().collect(),
                    _ => vec![index],
                };
                param_names = args
                    .iter()
                    .filter_map(|arg| match &arg.kind {
                        ExprKind::Ident(name) => Some(name.clone()),
                        _ => None,
                    })
                    .collect();
                if !param_names.is_empty() {
                    break;
                }
            }
        }
        if param_names.is_empty() {
            return vec![];
        }

        let mut result = vec![Variance::Inferred; param_names.len()];
        let mut has_covariant_use = vec![false; param_names.len()];
        let mut has_contravariant_use = vec![false; param_names.len()];
        let mut has_public_mutable_use = vec![false; param_names.len()];

        for base in &class.bases {
            let ExprKind::Index { obj, index } = &base.kind else { continue };
            let ExprKind::Ident(base_name) = &obj.kind else { continue };
            if base_name == "Generic" || base_name == "Protocol" {
                continue;
            }
            let Some(base_variances) = self
                .class_type_param_variance
                .get(base_name.as_str())
                .cloned()
                .or_else(|| Self::builtin_generic_variances(base_name))
            else {
                continue;
            };
            let args: Vec<&Expr> = match &index.kind {
                ExprKind::Tuple(items) => items.iter().collect(),
                _ => vec![index],
            };
            for (idx, arg) in args.iter().enumerate() {
                let Some(expected) = base_variances.get(idx).copied() else { continue };
                let ExprKind::Ident(arg_name) = &arg.kind else { continue };
                let Some(param_idx) = param_names.iter().position(|name| name == arg_name) else { continue };
                if matches!(expected, Variance::Covariant) {
                    has_covariant_use[param_idx] = true;
                } else if matches!(expected, Variance::Contravariant) {
                    has_contravariant_use[param_idx] = true;
                } else if matches!(expected, Variance::Invariant) {
                    has_public_mutable_use[param_idx] = true;
                }
                result[param_idx] = Self::merge_variance_use(result[param_idx], expected);
            }
        }

        if let Some(class_info) = class_info {
            let param_ids: Vec<TypeVarId> = class_info.type_params.iter().map(|tp| tp.id).collect();
            for (idx, param_id) in param_ids.iter().enumerate() {
                let ids = HashSet::from([*param_id]);
                for (field_name, field) in &class_info.fields {
                    if field.defined_in != class.name {
                        continue;
                    }
                    if field_name.starts_with('_') || field.is_classvar {
                        continue;
                    }
                    if Self::type_contains_type_var_ids(&field.ty, &ids) {
                        let field_var = if class_info.dataclass_frozen || field.is_final || field.is_property {
                            has_covariant_use[idx] = true;
                            Variance::Covariant
                        } else {
                            has_public_mutable_use[idx] = true;
                            Variance::Invariant
                        };
                        result[idx] = Self::merge_variance_use(result[idx], field_var);
                    }
                }
                for (method_name, method) in &class_info.methods {
                    if method.defined_in != class.name {
                        continue;
                    }
                    let Type::Fun { params, ret, .. } = &method.ty else { continue };
                    if Self::type_contains_type_var_ids(ret, &ids) {
                        has_covariant_use[idx] = true;
                        result[idx] = Self::merge_variance_use(result[idx], Variance::Covariant);
                    }
                    if method_name == "__init__" {
                        continue;
                    }
                    let param_start = if !method.is_static && !params.is_empty() { 1 } else { 0 };
                    for param in params.iter().skip(param_start) {
                        if Self::type_contains_type_var_ids(param, &ids) {
                            let use_var = if method.is_property {
                                has_covariant_use[idx] = true;
                                Variance::Covariant
                            } else {
                                has_contravariant_use[idx] = true;
                                Variance::Contravariant
                            };
                            result[idx] = Self::merge_variance_use(result[idx], use_var);
                        }
                    }
                }
            }
        }

        for stmt in &class.body {
            match &stmt.kind {
                StmtKind::Assign { target, type_annot: Some(annot), .. } => {
                    let Pattern::Name(field_name, _) = target else { continue; };
                    let field = class_info.and_then(|info| info.fields.get(field_name));
                    for (idx, param_name) in param_names.iter().enumerate() {
                        let singleton = HashSet::from([param_name.as_str()]);
                        if Self::annot_contains_named_type_param(annot, &singleton) {
                            let field_var = if class_info.is_some_and(|info| info.dataclass_frozen)
                                || field.is_some_and(|field| field.is_final || field.is_property)
                            {
                                has_covariant_use[idx] = true;
                                Variance::Covariant
                            } else {
                                has_public_mutable_use[idx] = true;
                                Variance::Invariant
                            };
                            result[idx] = Self::merge_variance_use(result[idx], field_var);
                        }
                    }
                }
                StmtKind::Decorated { inner, .. } => {
                    if let StmtKind::Assign { target, type_annot: Some(annot), .. } = &inner.kind {
                        let Pattern::Name(field_name, _) = target else { continue; };
                        let field = class_info.and_then(|info| info.fields.get(field_name));
                        for (idx, param_name) in param_names.iter().enumerate() {
                            let singleton = HashSet::from([param_name.as_str()]);
                            if Self::annot_contains_named_type_param(annot, &singleton) {
                                let field_var = if class_info.is_some_and(|info| info.dataclass_frozen)
                                    || field.is_some_and(|field| field.is_final || field.is_property)
                                {
                                    has_covariant_use[idx] = true;
                                    Variance::Covariant
                                } else {
                                    has_public_mutable_use[idx] = true;
                                    Variance::Invariant
                                };
                                result[idx] = Self::merge_variance_use(result[idx], field_var);
                            }
                        }
                    }
                }
                _ => {}
            }
            let (fun, is_property, is_setter) = match &stmt.kind {
                StmtKind::FunDef(fun) => (Some(fun), false, false),
                StmtKind::Decorated { decorators, inner } => {
                    let StmtKind::FunDef(fun) = &inner.kind else { continue };
                    let mut is_property = false;
                    let mut is_setter = false;
                    for decorator in decorators {
                        match &decorator.kind {
                            ExprKind::Ident(name) if name == "property" => is_property = true,
                            ExprKind::Member { field, .. } if field == "setter" => is_setter = true,
                            _ => {}
                        }
                    }
                    (Some(fun), is_property, is_setter)
                }
                _ => (None, false, false),
            };
            let Some(fun) = fun else { continue };
            for (idx, param_name) in param_names.iter().enumerate() {
                let singleton = HashSet::from([param_name.as_str()]);
                if let Some(ret) = &fun.return_type {
                    if Self::annot_contains_named_type_param(ret, &singleton) {
                        has_covariant_use[idx] = true;
                        result[idx] = Self::merge_variance_use(result[idx], Variance::Covariant);
                    }
                }
                if fun.name != "__init__" {
                    let param_start = if !fun.params.is_empty() && matches!(fun.params[0].name.as_str(), "self" | "cls") {
                        1
                    } else {
                        0
                    };
                    for param in fun.params.iter().skip(param_start) {
                        if let Some(annot) = &param.type_annot {
                            if Self::annot_contains_named_type_param(annot, &singleton) {
                                let use_var = if is_property && !is_setter {
                                    has_covariant_use[idx] = true;
                                    Variance::Covariant
                                } else {
                                    has_contravariant_use[idx] = true;
                                    Variance::Contravariant
                                };
                                result[idx] = Self::merge_variance_use(result[idx], use_var);
                            }
                        }
                    }
                } else {
                    for init_stmt in &fun.body {
                        let StmtKind::Reassign { target, value } = &init_stmt.kind else { continue; };
                        let ExprKind::Member { obj, field } = &target.kind else { continue; };
                        let ExprKind::Ident(self_name) = &obj.kind else { continue; };
                        if self_name != "self" || field.starts_with('_') {
                            continue;
                        }
                        let ExprKind::Ident(value_name) = &value.kind else { continue; };
                        let Some(param) = fun.params.iter().find(|param| param.name == *value_name) else { continue; };
                        let Some(annot) = &param.type_annot else { continue; };
                        if !Self::annot_contains_named_type_param(annot, &singleton) {
                            continue;
                        }
                        if class_info.is_some_and(|info| info.dataclass_frozen)
                            || class_info
                                .and_then(|info| info.fields.get(field))
                                .is_some_and(|field_info| field_info.is_final || field_info.is_property)
                        {
                            continue;
                        }
                        has_public_mutable_use[idx] = true;
                        result[idx] = Self::merge_variance_use(result[idx], Variance::Invariant);
                    }
                }
            }
        }

        for idx in 0..result.len() {
            result[idx] = if has_public_mutable_use[idx]
                || (has_covariant_use[idx] && has_contravariant_use[idx])
            {
                Variance::Invariant
            } else if has_covariant_use[idx] {
                Variance::Covariant
            } else if has_contravariant_use[idx] {
                Variance::Contravariant
            } else if matches!(result[idx], Variance::Inferred) {
                Variance::Invariant
            } else {
                result[idx]
            };
        }

        result
            .into_iter()
            .map(|v| if matches!(v, Variance::Inferred) { Variance::Invariant } else { v })
            .collect()
    }

    fn type_contains_named_type_param(ty: &Type, params: &HashSet<&str>) -> bool {
        match ty {
            Type::Var(_) | Type::Unknown | Type::Any | Type::Never | Type::Int | Type::Float
            | Type::Complex | Type::Bool | Type::Str | Type::None | Type::Bytes
            | Type::Literal(_) | Type::LiteralString => false,
            Type::Record { name, fields } => {
                params.contains(name.as_str())
                    || fields
                        .iter()
                        .any(|(_, field_ty)| Self::type_contains_named_type_param(field_ty, params))
            }
            Type::ValueObject { name, base } => {
                params.contains(name.as_str()) || Self::type_contains_named_type_param(base, params)
            }
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner)
            | Type::TypeGuard(inner)
            | Type::TypeIs(inner) => Self::type_contains_named_type_param(inner, params),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                Self::type_contains_named_type_param(key, params)
                    || Self::type_contains_named_type_param(value, params)
            }
            Type::Tuple(items) | Type::Union(items) => items
                .iter()
                .any(|item| Self::type_contains_named_type_param(item, params)),
            Type::TupleShape(shape) => {
                shape
                    .prefix
                    .iter()
                    .any(|item| Self::type_contains_named_type_param(item, params))
                    || shape
                        .suffix
                        .iter()
                        .any(|item| Self::type_contains_named_type_param(item, params))
                    || match &shape.middle {
                        Some(TupleMiddle::Unbounded(inner)) => {
                            Self::type_contains_named_type_param(inner, params)
                        }
                        _ => false,
                    }
            }
            Type::Fun { params: fun_params, ret, .. } => {
                fun_params
                    .iter()
                    .any(|param| Self::type_contains_named_type_param(param, params))
                    || Self::type_contains_named_type_param(ret, params)
            }
            Type::Tensor(_) => false,
        }
    }

    fn type_contains_type_var_ids(ty: &Type, ids: &HashSet<TypeVarId>) -> bool {
        match ty {
            Type::Var(id) => ids.contains(id),
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => Self::type_contains_type_var_ids(inner, ids),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                Self::type_contains_type_var_ids(key, ids)
                    || Self::type_contains_type_var_ids(value, ids)
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().any(|item| Self::type_contains_type_var_ids(item, ids))
            }
            Type::TupleShape(shape) => {
                shape
                    .prefix
                    .iter()
                    .any(|item| Self::type_contains_type_var_ids(item, ids))
                    || shape
                        .suffix
                        .iter()
                        .any(|item| Self::type_contains_type_var_ids(item, ids))
                    || match &shape.middle {
                        Some(TupleMiddle::Unbounded(inner)) => {
                            Self::type_contains_type_var_ids(inner, ids)
                        }
                        Some(TupleMiddle::TypeVarTuple(id)) => ids.contains(id),
                        None => false,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params.iter().any(|param| Self::type_contains_type_var_ids(param, ids))
                    || Self::type_contains_type_var_ids(ret, ids)
            }
            Type::Record { fields, .. } => fields
                .iter()
                .any(|(_, field_ty)| Self::type_contains_type_var_ids(field_ty, ids)),
            Type::ValueObject { base, .. } => Self::type_contains_type_var_ids(base, ids),
            _ => false,
        }
    }

    fn record_type_args(&self, ty: &Type) -> Option<(String, Vec<Type>)> {
        let Type::Record { name, fields } = self.subst.resolve_type(ty) else {
            return None;
        };
        self.type_args_from_record_fields(&fields)
            .map(|args| (name, args))
    }

    fn nominal_variance_verdict(&self, value: &Type, target: &Type) -> Option<bool> {
        let Some((target_name, target_args)) = self.record_type_args(target) else {
            return None;
        };
        let Some((value_name, value_args)) = self.record_type_args(value) else {
            return None;
        };
        if target_name != value_name {
            return None;
        }
        let Some(class_info) = self.class_infos.get(&target_name) else {
            return None;
        };
        let variances: Vec<Variance> = self
            .class_type_param_variance
            .get(&target_name)
            .cloned()
            .unwrap_or_else(|| class_info.type_params.iter().map(|tp| tp.variance).collect());
        if variances.len() != class_info.type_params.len() {
            return None;
        }
        let target_map = self.specialization_type_arg_map(class_info, &target_args);
        let value_map = self.specialization_type_arg_map(class_info, &value_args);
        for (tp, variance) in class_info.type_params.iter().zip(variances.iter()) {
            let Some(value_arg) = value_map.get(&tp.id) else {
                return None;
            };
            let Some(target_arg) = target_map.get(&tp.id) else {
                return None;
            };
            let value_arg = Self::normalize_variadic_type_param_binding(value_arg);
            let target_arg = Self::normalize_variadic_type_param_binding(target_arg);
            let ok = match variance {
                _ if matches!(tp.kind, TypeVarKind::TypeVarTuple) => {
                    self.is_annotation_assignable_strict(&value_arg, &target_arg)
                }
                Variance::Covariant => self.is_annotation_assignable_strict(&value_arg, &target_arg),
                Variance::Contravariant => self.is_annotation_assignable_strict(&target_arg, &value_arg),
                Variance::Invariant | Variance::Inferred => {
                    self.is_annotation_assignable_strict(&value_arg, &target_arg)
                        && self.is_annotation_assignable_strict(&target_arg, &value_arg)
                }
            };
            if !ok {
                return Some(false);
            }
        }
        Some(true)
    }

    fn normalize_variadic_type_param_binding(ty: &Type) -> Type {
        match ty {
            Type::Tuple(items) => {
                let mut prefix = Vec::new();
                let mut suffix = Vec::new();
                let mut middle: Option<TupleMiddle> = None;
                let mut saw_variadic = false;
                for item in items {
                    match item {
                        Type::TupleVar(inner) => {
                            if middle.is_none() {
                                middle = Some(TupleMiddle::Unbounded(inner.clone()));
                                saw_variadic = true;
                            } else {
                                return Type::Tuple(items.clone());
                            }
                        }
                        Type::TupleShape(shape) => {
                            if middle.is_none() {
                                prefix.extend(shape.prefix.clone());
                                middle = shape.middle.clone();
                                suffix.extend(shape.suffix.clone());
                                saw_variadic = true;
                            } else {
                                return Type::Tuple(items.clone());
                            }
                        }
                        other => {
                            if middle.is_some() {
                                suffix.push(other.clone());
                            } else {
                                prefix.push(other.clone());
                            }
                        }
                    }
                }
                if saw_variadic {
                    Self::normalize_tuple_type(prefix, middle, suffix)
                } else {
                    ty.clone()
                }
            }
            _ => ty.clone(),
        }
    }

    fn nominal_variance_mismatch(&self, value: &Type, target: &Type) -> bool {
        matches!(self.nominal_variance_verdict(value, target), Some(false))
    }

    fn validate_self_usage_in_annot(&mut self, annot: &TypeAnnot, allowed: bool) {
        if Self::annot_contains_subscripted_self(annot) {
            self.errors.push(TypeError::other(
                "Self is not subscriptable",
                annot.span,
            ));
        }
        if Self::annot_contains_self(annot) && !allowed {
            self.errors.push(TypeError::other(
                "Self is not valid in this context",
                annot.span,
            ));
        }
    }

    fn validate_self_usage_in_expr_type_context(&mut self, expr: &Expr, allowed: bool) {
        if Self::expr_type_context_contains_name(expr, "Self") && !allowed {
            self.errors.push(TypeError::other(
                "Self is not valid in this context",
                expr.span,
            ));
        }
    }

    fn expr_is_explicit_current_class_constructor(expr: &Expr, class_name: &str) -> bool {
        match &expr.kind {
            ExprKind::Call { func, .. } => match &func.kind {
                ExprKind::Ident(name) => name == class_name,
                ExprKind::Index { obj, .. } => {
                    matches!(&obj.kind, ExprKind::Ident(name) if name == class_name)
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn report_invalid_self_return_constructors(&mut self, stmts: &[Stmt], class_name: &str) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Return(Some(expr)) => {
                    if Self::expr_is_explicit_current_class_constructor(expr, class_name) {
                        self.errors.push(TypeError::other(
                            "methods returning Self must not explicitly construct the current concrete class",
                            expr.span,
                        ));
                    }
                }
                StmtKind::If { branches, else_body } => {
                    for (_, body) in branches {
                        self.report_invalid_self_return_constructors(body, class_name);
                    }
                    if let Some(else_body) = else_body {
                        self.report_invalid_self_return_constructors(else_body, class_name);
                    }
                }
                StmtKind::While { body, else_body, .. } => {
                    self.report_invalid_self_return_constructors(body, class_name);
                    if let Some(else_body) = else_body {
                        self.report_invalid_self_return_constructors(else_body, class_name);
                    }
                }
                StmtKind::With { body, .. } => {
                    self.report_invalid_self_return_constructors(body, class_name);
                }
                StmtKind::For { body, else_body, .. } => {
                    self.report_invalid_self_return_constructors(body, class_name);
                    if let Some(else_body) = else_body {
                        self.report_invalid_self_return_constructors(else_body, class_name);
                    }
                }
                StmtKind::Try {
                    try_body,
                    except_handlers,
                    else_body,
                    finally_body,
                } => {
                    self.report_invalid_self_return_constructors(try_body, class_name);
                    for handler in except_handlers {
                        self.report_invalid_self_return_constructors(&handler.body, class_name);
                    }
                    if let Some(else_body) = else_body {
                        self.report_invalid_self_return_constructors(else_body, class_name);
                    }
                    if let Some(finally_body) = finally_body {
                        self.report_invalid_self_return_constructors(finally_body, class_name);
                    }
                }
                _ => {}
            }
        }
    }

    fn current_class_generic_names(&self) -> HashSet<String> {
        self.class_generic_name_scopes
            .last()
            .cloned()
            .unwrap_or_default()
    }

    fn current_function_generic_names(&self) -> HashSet<String> {
        self.function_generic_name_scopes
            .last()
            .cloned()
            .unwrap_or_default()
    }

    fn current_forbidden_generic_names(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        for scope in &self.forbidden_generic_name_scopes {
            out.extend(scope.iter().cloned());
        }
        out
    }

    fn current_annotation_allowed_generic_names(&self) -> HashSet<String> {
        let mut out = self.current_class_generic_names();
        out.extend(self.current_function_generic_names());
        out
    }

    fn is_typevar_candidate_name(
        &self,
        name: &str,
        allowed: &HashSet<String>,
        forbidden: &HashSet<String>,
    ) -> bool {
        allowed.contains(name)
            || forbidden.contains(name)
            || self.module_type_var_names.contains(name)
    }

    fn collect_typevar_names_in_annot(
        &self,
        annot: &TypeAnnot,
        allowed: &HashSet<String>,
        forbidden: &HashSet<String>,
        out: &mut HashSet<String>,
    ) {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                if self.is_typevar_candidate_name(name, allowed, forbidden) {
                    out.insert(name.clone());
                }
            }
            TypeAnnotKind::StringExpr(_) => {}
            TypeAnnotKind::Subscript { name, args } => {
                if self.is_typevar_candidate_name(name, allowed, forbidden) {
                    out.insert(name.clone());
                }
                for arg in args {
                    self.collect_typevar_names_in_annot(arg, allowed, forbidden, out);
                }
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                for item in items {
                    self.collect_typevar_names_in_annot(item, allowed, forbidden, out);
                }
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.collect_typevar_names_in_annot(inner, allowed, forbidden, out);
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                for param in params {
                    self.collect_typevar_names_in_annot(param, allowed, forbidden, out);
                }
                self.collect_typevar_names_in_annot(ret, allowed, forbidden, out);
            }
            TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => {}
        }
    }

    fn validate_typevar_scope_in_annot(
        &mut self,
        annot: &TypeAnnot,
        allowed: &HashSet<String>,
        forbidden: &HashSet<String>,
    ) {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                if forbidden.contains(name) && !allowed.contains(name) {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' is not in scope for this annotation", name),
                        annot.span,
                    ));
                } else if self.is_typevar_candidate_name(name, allowed, forbidden)
                    && !allowed.contains(name)
                {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' is not in scope for this annotation", name),
                        annot.span,
                    ));
                }
            }
            TypeAnnotKind::StringExpr(_) => {}
            TypeAnnotKind::Subscript { name, args } => {
                if forbidden.contains(name) && !allowed.contains(name) {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' is not in scope for this annotation", name),
                        annot.span,
                    ));
                } else if self.is_typevar_candidate_name(name, allowed, forbidden)
                    && !allowed.contains(name)
                {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' is not in scope for this annotation", name),
                        annot.span,
                    ));
                }
                for arg in args {
                    self.validate_typevar_scope_in_annot(arg, allowed, forbidden);
                }
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                for item in items {
                    self.validate_typevar_scope_in_annot(item, allowed, forbidden);
                }
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.validate_typevar_scope_in_annot(inner, allowed, forbidden);
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                for param in params {
                    self.validate_typevar_scope_in_annot(param, allowed, forbidden);
                }
                self.validate_typevar_scope_in_annot(ret, allowed, forbidden);
            }
            TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => {}
        }
    }

    fn validate_typevar_scope_in_expr_type_context(
        &mut self,
        expr: &Expr,
        allowed: &HashSet<String>,
        forbidden: &HashSet<String>,
    ) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if forbidden.contains(name) && !allowed.contains(name) {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' is not in scope in this type expression", name),
                        expr.span,
                    ));
                } else if self.is_typevar_candidate_name(name, allowed, forbidden)
                    && !allowed.contains(name)
                {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' is not in scope in this type expression", name),
                        expr.span,
                    ));
                }
            }
            ExprKind::Index { obj, index } => {
                self.validate_typevar_scope_in_expr_type_context(obj, allowed, forbidden);
                self.validate_typevar_scope_in_expr_type_context(index, allowed, forbidden);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Set(items) => {
                for item in items {
                    self.validate_typevar_scope_in_expr_type_context(item, allowed, forbidden);
                }
            }
            ExprKind::Dict(items) => {
                for (k, v) in items {
                    self.validate_typevar_scope_in_expr_type_context(k, allowed, forbidden);
                    self.validate_typevar_scope_in_expr_type_context(v, allowed, forbidden);
                }
            }
            ExprKind::BinOp { left, right, .. } => {
                self.validate_typevar_scope_in_expr_type_context(left, allowed, forbidden);
                self.validate_typevar_scope_in_expr_type_context(right, allowed, forbidden);
            }
            ExprKind::Member { obj, .. } | ExprKind::Starred(obj) => {
                self.validate_typevar_scope_in_expr_type_context(obj, allowed, forbidden);
            }
            ExprKind::Call { func, args, kwargs } => {
                self.validate_typevar_scope_in_expr_type_context(func, allowed, forbidden);
                for arg in args {
                    self.validate_typevar_scope_in_expr_type_context(arg, allowed, forbidden);
                }
                for (_, arg) in kwargs {
                    self.validate_typevar_scope_in_expr_type_context(arg, allowed, forbidden);
                }
            }
            _ => {}
        }
    }

    fn class_declared_generic_names(&self, class: &ClassDef) -> HashSet<String> {
        self.class_infos
            .get(&class.name)
            .map(|info| info.type_params.iter().map(|tp| tp.name.clone()).collect())
            .unwrap_or_default()
    }

    fn pep695_type_param_defs_from_annots(&mut self, annots: &[TypeAnnot]) -> Vec<TypeVarDef> {
        let mut out = Vec::new();
        for annot in annots {
            let (raw_name, upper_bound, constraints) = match &annot.kind {
                TypeAnnotKind::Named(raw_name) => (raw_name.as_str(), None, Vec::new()),
                TypeAnnotKind::Subscript { name, args } if name == "__TypeParam" && args.len() == 2 => {
                    let TypeAnnotKind::Named(raw_name) = &args[0].kind else {
                        continue;
                    };
                    match &args[1].kind {
                        TypeAnnotKind::TypeList(items) => {
                            let mut constraints = Vec::new();
                            for item in items {
                                if let Ok(ty) = self.resolve_type_annot(item) {
                                    constraints.push(ty);
                                }
                            }
                            (raw_name.as_str(), None, constraints)
                        }
                        _ => (
                            raw_name.as_str(),
                            self.resolve_type_annot(&args[1]).ok().map(Box::new),
                            Vec::new(),
                        ),
                    }
                }
                _ => continue,
            };
            let (kind, name) = if let Some(rest) = raw_name.strip_prefix("**") {
                (TypeVarKind::ParamSpec, rest.to_string())
            } else if let Some(rest) = raw_name.strip_prefix('*') {
                (TypeVarKind::TypeVarTuple, rest.to_string())
            } else {
                (TypeVarKind::TypeVar, raw_name.to_string())
            };
            out.push(TypeVarDef {
                id: self.fresh.fresh_type_var(),
                name,
                kind,
                upper_bound,
                constraints,
                variance: Variance::Inferred,
                default: None,
            });
        }
        out
    }

    fn resolve_typevar_default_expr(&mut self, expr: &Expr) -> Option<Type> {
        use crate::declare::resolve_type_expr as decl_resolve_type_expr;
        let fallback_type_vars: HashMap<String, TypeVarDef> = self
            .type_var_defs
            .values()
            .cloned()
            .map(|def| (def.name.clone(), def))
            .collect();
        match &expr.kind {
            ExprKind::List(items) | ExprKind::Tuple(items) => Some(Type::Tuple(
                items.iter().filter_map(|item| decl_resolve_type_expr(item, &fallback_type_vars)).collect()
            )),
            ExprKind::Ellipsis => Some(Type::Unknown),
            ExprKind::Index { obj, index } => {
                if let ExprKind::Ident(name) = &obj.kind {
                    if name == "Unpack" {
                        let inner = decl_resolve_type_expr(index, &fallback_type_vars)?;
                        return Some(match inner {
                            Type::Var(id)
                                if self
                                    .type_var_defs
                                    .get(&id)
                                    .is_some_and(|tv| matches!(tv.kind, TypeVarKind::TypeVarTuple)) =>
                            {
                                Type::TupleShape(TupleShape {
                                    prefix: Vec::new(),
                                    middle: Some(TupleMiddle::TypeVarTuple(id)),
                                    suffix: Vec::new(),
                                })
                            }
                            other => other,
                        });
                    }
                }
                decl_resolve_type_expr(expr, &fallback_type_vars)
            }
            _ => decl_resolve_type_expr(expr, &fallback_type_vars),
        }
    }

    fn typevar_default_satisfies_bound(&self, default_ty: &Type, bound_ty: &Type) -> bool {
        if let Type::Var(id) = default_ty {
            if let Some(def) = self.type_var_defs.get(id) {
                if let Some(source_bound) = def.upper_bound.as_deref() {
                    return assignable::is_assignable(
                        &self.subst.resolve_type(source_bound),
                        &self.subst.resolve_type(bound_ty),
                        &self.subst,
                        &self.hierarchy,
                    );
                }
                if !def.constraints.is_empty() {
                    return def.constraints.iter().all(|constraint| {
                        assignable::is_assignable(
                            &self.subst.resolve_type(constraint),
                            &self.subst.resolve_type(bound_ty),
                            &self.subst,
                            &self.hierarchy,
                        )
                    });
                }
            }
        }
        assignable::is_assignable(
            &self.subst.resolve_type(default_ty),
            &self.subst.resolve_type(bound_ty),
            &self.subst,
            &self.hierarchy,
        )
    }

    fn typevar_default_satisfies_constraints(&self, default_ty: &Type, constraints: &[Type]) -> bool {
        if let Type::Var(id) = default_ty {
            if let Some(def) = self.type_var_defs.get(id) {
                if !def.constraints.is_empty() {
                    return def.constraints.iter().all(|source| {
                        constraints.iter().any(|target| Self::assert_type_equivalent(source, target))
                    });
                }
                if let Some(source_bound) = def.upper_bound.as_deref() {
                    return constraints.iter().any(|target| Self::assert_type_equivalent(source_bound, target));
                }
            }
        }
        constraints.iter().any(|constraint| Self::assert_type_equivalent(default_ty, constraint))
    }

    fn collect_frozen_type_vars_in_type(&self, ty: &Type, out: &mut Vec<TypeVarId>) {
        match self.subst.resolve_type(ty) {
            Type::Var(id) => {
                if self.subst.frozen.contains(&id) {
                    out.push(id);
                }
            }
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner)
            | Type::Optional(inner) => self.collect_frozen_type_vars_in_type(&inner, out),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                self.collect_frozen_type_vars_in_type(&key, out);
                self.collect_frozen_type_vars_in_type(&value, out);
            }
            Type::Tuple(items) | Type::Union(items) => {
                for item in items {
                    self.collect_frozen_type_vars_in_type(&item, out);
                }
            }
            Type::TupleShape(shape) => {
                for item in &shape.prefix {
                    self.collect_frozen_type_vars_in_type(item, out);
                }
                if let Some(middle) = &shape.middle {
                    match middle {
                        TupleMiddle::Unbounded(inner) => {
                            self.collect_frozen_type_vars_in_type(inner, out);
                        }
                        TupleMiddle::TypeVarTuple(id) => {
                            if self.subst.frozen.contains(id) {
                                out.push(*id);
                            }
                        }
                    }
                }
                for item in &shape.suffix {
                    self.collect_frozen_type_vars_in_type(item, out);
                }
            }
            Type::Fun { params, ret, .. } => {
                for param in params {
                    self.collect_frozen_type_vars_in_type(&param, out);
                }
                self.collect_frozen_type_vars_in_type(&ret, out);
            }
            Type::Record { fields, .. } => {
                for (_, field_ty) in fields {
                    self.collect_frozen_type_vars_in_type(&field_ty, out);
                }
            }
            Type::ValueObject { base, .. } => self.collect_frozen_type_vars_in_type(&base, out),
            _ => {}
        }
    }

    fn apply_simple_typevar_defaults_to_solved_return(
        &self,
        declared_params: &[Type],
        ret: &Type,
        solved_ret: &Type,
    ) -> (Type, bool) {
        let mut frozen = Vec::new();
        for param in declared_params {
            self.collect_frozen_type_vars_in_type(param, &mut frozen);
        }
        self.collect_frozen_type_vars_in_type(ret, &mut frozen);
        frozen.sort_by_key(|id| id.0);
        frozen.dedup();

        let default_map: HashMap<TypeVarId, Type> = frozen
            .into_iter()
            .enumerate()
            .filter_map(|(idx, original_id)| {
                let default = self
                    .type_var_defs
                    .get(&original_id)
                    .and_then(|def| def.default.as_deref())
                    .filter(|default| !matches!(default, Type::Var(_)))?;
                Some((TypeVarId(200_000 + idx as u32), default.clone()))
            })
            .collect();

        fn replace(ty: &Type, defaults: &HashMap<TypeVarId, Type>, used_default: &mut bool) -> Type {
            match ty {
                Type::Var(id) => {
                    if let Some(default) = defaults.get(id).cloned() {
                        *used_default = true;
                        default
                    } else {
                        Type::Var(*id)
                    }
                }
                Type::List(inner) => Type::List(Box::new(replace(inner, defaults, used_default))),
                Type::Set(inner) => Type::Set(Box::new(replace(inner, defaults, used_default))),
                Type::FrozenSet(inner) => {
                    Type::FrozenSet(Box::new(replace(inner, defaults, used_default)))
                }
                Type::TupleVar(inner) => {
                    Type::TupleVar(Box::new(replace(inner, defaults, used_default)))
                }
                Type::TypeType(inner) => {
                    Type::TypeType(Box::new(replace(inner, defaults, used_default)))
                }
                Type::Optional(inner) => {
                    Type::Optional(Box::new(replace(inner, defaults, used_default)))
                }
                Type::Dict(key, value) => Type::Dict(
                    Box::new(replace(key, defaults, used_default)),
                    Box::new(replace(value, defaults, used_default)),
                ),
                Type::Mapping(key, value) => Type::Mapping(
                    Box::new(replace(key, defaults, used_default)),
                    Box::new(replace(value, defaults, used_default)),
                ),
                Type::Tuple(items) => {
                    Type::Tuple(
                        items
                            .iter()
                            .map(|item| replace(item, defaults, used_default))
                            .collect(),
                    )
                }
                Type::Union(items) => {
                    Type::Union(
                        items
                            .iter()
                            .map(|item| replace(item, defaults, used_default))
                            .collect(),
                    )
                }
                Type::TupleShape(shape) => Type::TupleShape(TupleShape {
                    prefix: shape
                        .prefix
                        .iter()
                        .map(|item| replace(item, defaults, used_default))
                        .collect(),
                    middle: shape.middle.as_ref().map(|middle| match middle {
                        TupleMiddle::Unbounded(inner) => {
                            TupleMiddle::Unbounded(Box::new(replace(inner, defaults, used_default)))
                        }
                        TupleMiddle::TypeVarTuple(id) => TupleMiddle::TypeVarTuple(*id),
                    }),
                    suffix: shape
                        .suffix
                        .iter()
                        .map(|item| replace(item, defaults, used_default))
                        .collect(),
                }),
                Type::Fun { params, effect, ret } => Type::Fun {
                    params: params
                        .iter()
                        .map(|param| replace(param, defaults, used_default))
                        .collect(),
                    effect: effect.clone(),
                    ret: Box::new(replace(ret, defaults, used_default)),
                },
                Type::Record { name, fields } => Type::Record {
                    name: name.clone(),
                    fields: fields
                        .iter()
                        .map(|(field_name, field_ty)| {
                            (
                                field_name.clone(),
                                replace(field_ty, defaults, used_default),
                            )
                        })
                        .collect(),
                },
                Type::ValueObject { name, base } => Type::ValueObject {
                    name: name.clone(),
                    base: Box::new(replace(base, defaults, used_default)),
                },
                other => other.clone(),
            }
        }

        let mut used_default = false;
        let replaced = replace(solved_ret, &default_map, &mut used_default);
        (replaced, used_default)
    }

    fn validate_pep695_type_param_annots(
        &mut self,
        annots: &[TypeAnnot],
        allowed: &HashSet<String>,
        forbidden: &HashSet<String>,
    ) {
        fn contains_unknown_named_type(this: &Checker, annot: &TypeAnnot) -> bool {
            match &annot.kind {
                TypeAnnotKind::Named(name) => {
                    !matches!(
                        name.as_str(),
                        "int" | "float" | "complex" | "bool" | "str" | "None" | "NoneType" | "bytes"
                            | "Any" | "Never" | "NoReturn" | "object" | "type" | "Type"
                            | "list" | "dict" | "tuple" | "set" | "frozenset"
                            | "List" | "Dict" | "Tuple" | "Set" | "FrozenSet"
                            | "Sequence" | "Iterable" | "Iterator" | "Mapping" | "MutableMapping"
                            | "Optional" | "Union" | "Literal" | "Annotated"
                    ) && !this.type_vars.contains_key(name.as_str())
                        && !this.class_infos.contains_key(name.as_str())
                        && !this.type_alias_types.contains_key(name.as_str())
                        && !this.type_defs.contains_key(name.as_str())
                }
                TypeAnnotKind::Subscript { name, args } => {
                    if name == "__TypeParamInvalidList" {
                        return false;
                    }
                    contains_unknown_named_type(this, &TypeAnnot {
                        kind: TypeAnnotKind::Named(name.clone()),
                        span: annot.span,
                    }) || args.iter().any(|arg| contains_unknown_named_type(this, arg))
                }
                TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                    items.iter().any(|item| contains_unknown_named_type(this, item))
                }
                TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                    contains_unknown_named_type(this, inner)
                }
                TypeAnnotKind::Callable { params, ret, .. } => {
                    params.iter().any(|param| contains_unknown_named_type(this, param))
                        || contains_unknown_named_type(this, ret)
                }
                _ => false,
            }
        }

        for annot in annots {
            let TypeAnnotKind::Subscript { name, args } = &annot.kind else {
                continue;
            };
            if name != "__TypeParam" || args.len() != 2 {
                continue;
            }
            let bound = &args[1];
            match &bound.kind {
                TypeAnnotKind::Subscript { name, .. } if name == "__TypeParamInvalidList" => {
                    self.errors.push(TypeError::other("illegal expression form", bound.span));
                }
                TypeAnnotKind::TypeList(items) => {
                    if items.len() < 2 {
                        self.errors.push(TypeError::other(
                            "two or more types required",
                            bound.span,
                        ));
                        continue;
                    }
                    for item in items {
                        if matches!(item.kind, TypeAnnotKind::Unknown | TypeAnnotKind::NatLit(_) | TypeAnnotKind::NatBinOp { .. } | TypeAnnotKind::TypeList(_)) {
                            self.errors.push(TypeError::other("invalid expression form", item.span));
                            continue;
                        }
                        self.validate_typevar_scope_in_annot(item, allowed, forbidden);
                        if self.annot_contains_type_params_in_current_scope(item)
                            || self.annot_contains_typevar(item)
                        {
                            self.errors.push(TypeError::other("generic type not allowed", item.span));
                        } else if contains_unknown_named_type(self, item) {
                            self.errors.push(TypeError::other("generic type not allowed", item.span));
                        } else if matches!(&item.kind, TypeAnnotKind::Named(_))
                            && self.resolve_type_annot(item).ok().is_some_and(|ty| matches!(self.subst.resolve_type(&ty), Type::Unknown))
                        {
                            self.errors.push(TypeError::other("invalid expression form", item.span));
                        }
                    }
                }
                _ => {
                    if matches!(bound.kind, TypeAnnotKind::Unknown | TypeAnnotKind::NatLit(_) | TypeAnnotKind::NatBinOp { .. }) {
                        self.errors.push(TypeError::other("illegal expression form", bound.span));
                        continue;
                    }
                    self.validate_typevar_scope_in_annot(bound, allowed, forbidden);
                    if self.annot_contains_type_params_in_current_scope(bound)
                        || self.annot_contains_typevar(bound)
                    {
                        self.errors.push(TypeError::other("generic type not allowed", bound.span));
                    } else if contains_unknown_named_type(self, bound) {
                        self.errors.push(TypeError::other("generic type not allowed", bound.span));
                    } else if matches!(&bound.kind, TypeAnnotKind::Named(_))
                        && self.resolve_type_annot(bound).ok().is_some_and(|ty| matches!(self.subst.resolve_type(&ty), Type::Unknown))
                    {
                        self.errors.push(TypeError::other("invalid expression form", bound.span));
                    }
                }
            }
        }
    }

    fn typealiastype_expr_has_invalid_recursive_ref_with_guard(
        &self,
        expr: &Expr,
        alias_name: &str,
        guarded: bool,
    ) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => name == alias_name && !guarded,
            ExprKind::Str(text) => {
                let normalized = text
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                (!guarded && (normalized == alias_name
                    || normalized.starts_with(&format!("{alias_name}["))))
                    || (normalized.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                        && normalized != alias_name
                        && !Self::annot_runtime_builtin_name(&normalized)
                        && !self.type_vars.contains_key(normalized.as_str()))
            }
            ExprKind::Index { obj, index } => {
                let index_guarded = matches!(&obj.kind, ExprKind::Ident(name)
                    if matches!(name.as_str(),
                        "list" | "dict" | "tuple" | "set" | "frozenset"
                            | "Callable" | "Mapping" | "Sequence" | "Iterable" | "Iterator"
                    ));
                self.typealiastype_expr_has_invalid_recursive_ref_with_guard(obj, alias_name, guarded)
                    || self.typealiastype_expr_has_invalid_recursive_ref_with_guard(index, alias_name, guarded || index_guarded)
            }
            ExprKind::Tuple(items)
            | ExprKind::List(items)
            | ExprKind::Set(items) => items
                .iter()
                .any(|item| self.typealiastype_expr_has_invalid_recursive_ref_with_guard(item, alias_name, guarded)),
            ExprKind::Dict(items) => items.iter().any(|(k, v)| {
                self.typealiastype_expr_has_invalid_recursive_ref_with_guard(k, alias_name, guarded)
                    || self.typealiastype_expr_has_invalid_recursive_ref_with_guard(v, alias_name, guarded)
            }),
            ExprKind::BinOp { left, right, .. } => {
                self.typealiastype_expr_has_invalid_recursive_ref_with_guard(left, alias_name, guarded)
                    || self.typealiastype_expr_has_invalid_recursive_ref_with_guard(right, alias_name, guarded)
            }
            ExprKind::Member { obj, .. }
            | ExprKind::Starred(obj)
            | ExprKind::UnaryOp { operand: obj, .. } => {
                self.typealiastype_expr_has_invalid_recursive_ref_with_guard(obj, alias_name, guarded)
            }
            _ => false,
        }
    }

    fn typealiastype_expr_has_invalid_recursive_ref(&self, expr: &Expr, alias_name: &str) -> bool {
        self.typealiastype_expr_has_invalid_recursive_ref_with_guard(expr, alias_name, false)
    }

    fn typealiastype_expr_has_direct_recursive_ident(&self, expr: &Expr, alias_name: &str) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => name == alias_name,
            ExprKind::Index { obj, index } => {
                self.typealiastype_expr_has_direct_recursive_ident(obj, alias_name)
                    || self.typealiastype_expr_has_direct_recursive_ident(index, alias_name)
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Set(items) => items
                .iter()
                .any(|item| self.typealiastype_expr_has_direct_recursive_ident(item, alias_name)),
            ExprKind::Dict(items) => items.iter().any(|(k, v)| {
                self.typealiastype_expr_has_direct_recursive_ident(k, alias_name)
                    || self.typealiastype_expr_has_direct_recursive_ident(v, alias_name)
            }),
            ExprKind::BinOp { left, right, .. } => {
                self.typealiastype_expr_has_direct_recursive_ident(left, alias_name)
                    || self.typealiastype_expr_has_direct_recursive_ident(right, alias_name)
            }
            ExprKind::Member { obj, .. }
            | ExprKind::Starred(obj)
            | ExprKind::UnaryOp { operand: obj, .. } => {
                self.typealiastype_expr_has_direct_recursive_ident(obj, alias_name)
            }
            ExprKind::Call { func, args, kwargs } => {
                self.typealiastype_expr_has_direct_recursive_ident(func, alias_name)
                    || args
                        .iter()
                        .any(|arg| self.typealiastype_expr_has_direct_recursive_ident(arg, alias_name))
                    || kwargs
                        .iter()
                        .any(|(_, arg)| self.typealiastype_expr_has_direct_recursive_ident(arg, alias_name))
            }
            _ => false,
        }
    }

    fn register_typealiastype_assignment(&mut self, target: &Pattern, value: &Expr) -> bool {
        let Pattern::Name(target_name, _) = target else {
            return false;
        };
        let ExprKind::Call { func, args, kwargs } = &value.kind else {
            return false;
        };
        if !matches!(&func.kind, ExprKind::Ident(name) if name == "TypeAliasType") {
            return false;
        }

        self.type_alias_defs.insert(target_name.clone());

        if let Some(Expr { kind: ExprKind::Str(declared_name), span, .. }) = args.first() {
            if declared_name != target_name {
                self.errors.push(TypeError::other(
                    format!("TypeAliasType name '{}' does not match target '{}'", declared_name, target_name),
                    *span,
                ));
            }
        }

        let Some(body) = args.get(1) else {
            return true;
        };

        let type_params_expr = kwargs.iter().find(|(name, _)| name == "type_params").map(|(_, expr)| expr);
        let mut alias_type_vars = HashMap::new();
        let mut type_param_names = HashSet::new();
        if let Some(expr) = type_params_expr {
            match &expr.kind {
                ExprKind::Tuple(items) => {
                    let mut alias_param_defs = Vec::new();
                    for item in items {
                        match &item.kind {
                            ExprKind::Ident(name) => {
                                if let Some(&(id, kind)) = self.type_vars.get(name) {
                                    let def = self.type_var_defs.get(&id).cloned().unwrap_or(TypeVarDef {
                                        id,
                                        name: name.clone(),
                                        kind,
                                        upper_bound: None,
                                        constraints: vec![],
                                        variance: Variance::Inferred,
                                        default: None,
                                    });
                                    type_param_names.insert(name.clone());
                                    alias_type_vars.insert(name.clone(), def.clone());
                                    alias_param_defs.push(def);
                                } else {
                                    self.errors.push(TypeError::other(
                                        "type_params must contain only type parameter symbols",
                                        item.span,
                                    ));
                                }
                            }
                            _ => self.errors.push(TypeError::other(
                                "type_params must be a literal tuple of type parameters",
                                expr.span,
                            )),
                        }
                    }
                    self.alias_type_params.insert(target_name.clone(), alias_param_defs);
                    if items.is_empty() {
                        self.specialized_aliases.insert(target_name.clone());
                    }
                }
                _ => {
                    self.errors.push(TypeError::other(
                        "type_params must be a literal tuple of type parameters",
                        expr.span,
                    ));
                }
            }
        } else {
            self.specialized_aliases.insert(target_name.clone());
        }
        let has_variadic = self
            .alias_type_params
            .get(target_name)
            .into_iter()
            .flatten()
            .any(|param| matches!(param.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec));
        if has_variadic {
            self.generic_param_count.remove(target_name);
        }

        let mut used_type_vars = HashSet::new();
        self.collect_typevar_names_in_expr(body, &mut used_type_vars);
        let mut has_invalid_semantics = false;
        for used in used_type_vars {
            if !type_param_names.contains(&used) {
                self.errors.push(TypeError::other(
                    format!("type parameter '{}' is not in scope for this TypeAliasType", used),
                    body.span,
                ));
                has_invalid_semantics = true;
            }
        }

        if !self.is_valid_type_alias_expr_in_scope(body) {
            self.errors.push(TypeError::other(
                "invalid type alias expression",
                body.span,
            ));
            has_invalid_semantics = true;
        }

        if self.typealiastype_expr_has_invalid_recursive_ref(body, target_name) {
            self.errors.push(TypeError::other(
                "circular dependency in type alias",
                body.span,
            ));
            has_invalid_semantics = true;
        }
        if self.typealiastype_expr_has_direct_recursive_ident(body, target_name) {
            self.errors.push(TypeError::other(
                "circular dependency in type alias",
                body.span,
            ));
            has_invalid_semantics = true;
        }

        if let ExprKind::Ident(name) = &body.kind {
            if self.invalid_type_aliases.contains(name) {
                self.errors.push(TypeError::other(
                    "circular dependency in type alias",
                    body.span,
                ));
                has_invalid_semantics = true;
            }
        }

        let resolved_alias = {
            use crate::declare::resolve_type_expr as decl_resolve_type_expr;
            let fallback_type_vars: HashMap<String, TypeVarDef> = self
                .type_var_defs
                .values()
                .cloned()
                .map(|def| (def.name.clone(), def))
                .collect();
            decl_resolve_type_expr(body, &alias_type_vars)
                .or_else(|| decl_resolve_type_expr(body, &fallback_type_vars))
        };

        if let Some(alias_ty) = resolved_alias {
            self.type_alias_types.insert(target_name.clone(), alias_ty);
        }
        if has_invalid_semantics {
            self.invalid_type_aliases.insert(target_name.clone());
        }

        true
    }

    fn register_annotation_runtime_stmt_name(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Assign { target, type_annot, value } => {
                if let Pattern::Name(name, _) = target {
                    let type_like = !self.invalid_type_aliases.contains(name)
                        && self.runtime_binding_type_like_for_assign(type_annot.as_ref(), value, stmt.span);
                    self.bind_annotation_runtime_name(name.clone(), type_like);
                }
            }
            StmtKind::FunDef(fun) => {
                self.bind_annotation_runtime_name(fun.name.clone(), false);
            }
            StmtKind::ClassDef(class) => {
                self.bind_annotation_runtime_name(class.name.clone(), true);
            }
            StmtKind::Decorated { inner, .. } => self.register_annotation_runtime_stmt_name(inner),
            StmtKind::Import(import) => match &import.kind {
                uir::ImportKind::Module { path, alias } => {
                    let binding = alias
                        .clone()
                        .or_else(|| path.last().cloned())
                        .unwrap_or_default();
                    if !binding.is_empty() {
                        self.bind_annotation_runtime_name(binding, false);
                    }
                }
                uir::ImportKind::From { names, .. } => {
                    for (name, alias) in names {
                        self.bind_annotation_runtime_name(
                            alias.clone().unwrap_or_else(|| name.clone()),
                            true,
                        );
                    }
                }
                uir::ImportKind::Star { .. } => {}
            },
            _ => {}
        }
    }

    fn record_module_runtime_stmt_names(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Assign { target, .. } => self.record_module_runtime_pattern_names(target),
            StmtKind::Reassign { target, .. } | StmtKind::AnnReassign { target, .. } => {
                self.record_module_runtime_expr_target_names(target);
            }
            StmtKind::Decorated { inner, .. } => self.record_module_runtime_stmt_names(inner),
            _ => {}
        }
    }

    fn record_module_runtime_pattern_names(&mut self, pattern: &Pattern) {
        match pattern {
            Pattern::Name(name, _) => {
                self.module_runtime_names.insert(name.clone());
            }
            Pattern::Tuple(items, _) => {
                for item in items {
                    self.record_module_runtime_pattern_names(item);
                }
            }
            Pattern::Star(Some(name), _) => {
                self.module_runtime_names.insert(name.clone());
            }
            Pattern::Star(None, _) | Pattern::Wildcard(_) => {}
        }
    }

    fn record_module_runtime_expr_target_names(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                self.module_runtime_names.insert(name.clone());
            }
            ExprKind::Tuple(items) => {
                for item in items {
                    self.record_module_runtime_expr_target_names(item);
                }
            }
            _ => {}
        }
    }

    fn infer_expr_or_unknown_reporting(&mut self, expr: &Expr) -> Type {
        match self.infer_expr(expr) {
            Ok(ty) => ty,
            Err(err) => {
                let report_direct_undefined_ident = matches!(
                    (&expr.kind, &err.kind),
                    (ExprKind::Ident(_), TypeErrorKind::UndefinedVariable(_))
                );
                if report_direct_undefined_ident || Self::should_report_expr_error(&err) {
                    self.errors.push(err);
                }
                Type::Unknown
            }
        }
    }

    /// Check a complete module. Returns the substitution and any errors.
    pub fn check_module(mut self, module: &Module) -> CheckResult {
        self.postponed_annotations = module.stmts.iter().any(|stmt| {
            matches!(
                &stmt.kind,
                StmtKind::Import(uir::Import {
                    kind: uir::ImportKind::From { path, names },
                    ..
                }) if path.len() == 1
                    && path[0] == "__future__"
                    && names.iter().any(|(name, _)| name == "annotations")
            )
        });
        // Pass 1: Collect all declarations (classes, functions, type aliases, TypeVars, imports)
        let decls = crate::declare::collect_declarations(module);
        self.apply_declarations(&decls);
        for stmt in &module.stmts {
            self.record_module_runtime_stmt_names(stmt);
        }

        // Pass 2: Full type inference
        for stmt in &module.stmts {
            if let Err(e) = self.check_stmt(stmt) {
                self.errors.push(e);
            }
            self.register_annotation_runtime_stmt_name(stmt);
        }
        // Post-pass: validate @overload definitions
        self.validate_overloads(&module.stmts, true);
        CheckResult { subst: self.subst, errors: self.errors, bindings: self.bindings }
    }

    /// Pre-populate the checker from declarations collected in Pass 1.
    /// This enables forward references: all names are known before Pass 2 starts.
    fn apply_declarations(&mut self, decls: &crate::declare::Declarations) {
        // 1. TypeVar registrations — must come first so type annotations can resolve them
        for (name, tv_def) in &decls.type_vars {
            if !self.type_vars.contains_key(name) {
                // Re-register with checker's own fresh IDs so they participate in unification
                let tv_id = self.fresh.fresh_type_var();
                self.type_vars.insert(name.clone(), (tv_id, tv_def.kind));
                let mut rebound = tv_def.clone();
                rebound.id = tv_id;
                self.type_var_defs.insert(tv_id, rebound);
                self.subst.frozen.insert(tv_id);
                self.env.bind(name.clone(), Type::Var(tv_id), false);
            }
            self.module_type_var_names.insert(name.clone());
        }

        // 2. Type alias names
        for name in &decls.type_alias_names {
            self.type_alias_names.insert(name.clone());
        }
        for name in decls.dataclass_transforms.keys() {
            self.dataclass_transform_names.insert(name.clone());
        }
        for name in &decls.type_alias_defs {
            self.type_alias_defs.insert(name.clone());
        }
        for name in decls.type_alias_types.keys() {
            let mut visiting = HashSet::new();
            if let Some(expanded) = Self::expand_decl_type_alias_body(name, &decls.type_alias_types, &mut visiting) {
                self.type_alias_types.insert(name.clone(), expanded);
            }
        }

        // 3. Import bindings — bind all imported names so forward-referencing code can see them
        for (name, ty) in &decls.imports {
            if self.env.lookup(name).is_none() {
                self.env.bind(name.clone(), ty.clone(), false);
            }
        }
        for (name, (type_like, span)) in &decls.annotation_runtime_imports {
            self.decl_annotation_runtime_imports
                .insert(name.clone(), (*type_like, *span));
        }

        // 4. Class hierarchy — register all parent relationships
        for (child, parents) in &decls.hierarchy {
            self.hierarchy.add(child, parents);
        }

        // 5. @final classes
        for name in &decls.final_classes {
            self.final_classes.insert(name.clone());
        }

        // 6. Generic param counts
        for (name, count) in &decls.generic_param_count {
            self.generic_param_count.insert(name.clone(), *count);
        }
        for name in &decls.specialized_aliases {
            self.specialized_aliases.insert(name.clone());
        }
        for (name, params) in &decls.alias_type_params {
            self.alias_type_params.insert(name.clone(), params.clone());
        }

        for (name, meta) in &decls.function_meta {
            self.function_meta.insert(name.clone(), meta.clone());
        }
        for (name, meta) in &decls.method_meta {
            self.method_meta.insert(name.clone(), meta.clone());
        }
        for (name, td_name) in &decls.kwargs_unpack_typedicts {
            self.kwargs_unpack_typedicts.insert(name.clone(), td_name.clone());
        }
        for (name, td_name) in &decls.method_kwargs_unpack_typedicts {
            self.method_kwargs_unpack_typedicts.insert(name.clone(), td_name.clone());
        }

        // 7. Class methods, final methods, final fields — pre-populate
        for (name, methods) in &decls.class_methods {
            self.class_methods.entry(name.clone()).or_default().extend(methods.iter().cloned());
        }
        for (name, methods) in &decls.final_methods {
            self.final_methods.entry(name.clone()).or_default().extend(methods.iter().cloned());
        }
        for (name, fields) in &decls.final_fields {
            self.final_fields.entry(name.clone()).or_default().extend(fields.iter().cloned());
        }

        // 8. Class definitions — register type_defs and bind class names
        for (name, class_info) in &decls.classes {
            self.class_infos.insert(name.clone(), class_info.clone());
            // Build TypeDef from ClassInfo fields
            let fields: Vec<crate::env::FieldDef> = class_info.field_order.iter()
                .filter_map(|fname| class_info.fields.get(fname).map(|minfo| crate::env::FieldDef {
                    name: fname.clone(),
                    ty: minfo.ty.clone(),
                    has_default: if class_info.is_typeddict {
                        !minfo.is_required
                    } else {
                        minfo.has_default
                    },
                }))
                .collect();

            if !self.type_defs.contains_key(name) {
                self.type_defs.insert(name.clone(), crate::env::TypeDef {
                    name: name.clone(),
                    type_params: class_info.type_params.iter().map(|tp| tp.name.clone()).collect(),
                    fields,
                    base_type: None,
                });
            }

            // Pre-bind class name so forward references resolve
            if self.env.lookup(name).is_none() {
                self.env.bind(name.clone(), Type::Unknown, false);
            }
        }

        // 8b. Synthetic nominal types (for example `NewType`) that are not backed by
        // an explicit `class` statement.
        for (name, typedef) in &decls.type_defs {
            if !self.type_defs.contains_key(name) {
                self.type_defs.insert(name.clone(), typedef.clone());
            }
            if self.env.lookup(name).is_none() {
                let binding_ty = self.class_symbol_binding_type(name);
                self.env.bind(name.clone(), binding_ty, false);
            }
        }

        // 9. Function signatures — pre-bind so forward references resolve
        for (name, fun_type) in &decls.functions {
            if self.env.lookup(name).is_none() {
                self.env.bind(name.clone(), fun_type.clone(), false);
            }
        }

        // 10. Overloads
        for (name, sigs) in &decls.overloads {
            self.overloads.entry(name.clone()).or_default().extend(sigs.iter().cloned());
        }
        for (name, meta) in &decls.overload_meta {
            self.overload_meta.entry(name.clone()).or_default().extend(meta.iter().cloned());
        }
    }

    fn expand_decl_type_alias_body(
        name: &str,
        raw_aliases: &HashMap<String, Type>,
        visiting: &mut HashSet<String>,
    ) -> Option<Type> {
        if !visiting.insert(name.to_string()) {
            return raw_aliases.get(name).cloned();
        }
        let raw = raw_aliases.get(name)?.clone();
        let expanded = Self::expand_decl_alias_refs_in_type(&raw, raw_aliases, visiting);
        visiting.remove(name);
        Some(expanded)
    }

    fn record_specialization_args(fields: &[(String, Type)]) -> Option<Vec<Type>> {
        fields.iter().find_map(|(name, ty)| {
            if name != "__type_args__" {
                return None;
            }
            match ty {
                Type::Tuple(items) => Some(items.clone()),
                other => Some(vec![other.clone()]),
            }
        })
    }

    fn specialize_type_alias_with_args(&self, alias_name: &str, alias_ty: Type, type_args: &[Type]) -> Option<Type> {
        let params = self.alias_type_params.get(alias_name)?;
        if params.iter().any(|param| !matches!(param.kind, TypeVarKind::TypeVar)) {
            return None;
        }
        let replacements: HashMap<TypeVarId, Type> = params
            .iter()
            .enumerate()
            .map(|(idx, param)| (param.id, type_args.get(idx).cloned().unwrap_or(Type::Unknown)))
            .collect();

        fn replace(ty: Type, replacements: &HashMap<TypeVarId, Type>) -> Type {
            match ty {
                Type::Var(id) => replacements.get(&id).cloned().unwrap_or(Type::Var(id)),
                Type::Fun { params, effect, ret } => Type::Fun {
                    params: params.into_iter().map(|p| replace(p, replacements)).collect(),
                    effect,
                    ret: Box::new(replace(*ret, replacements)),
                },
                Type::List(inner) => Type::List(Box::new(replace(*inner, replacements))),
                Type::Dict(k, v) => Type::Dict(
                    Box::new(replace(*k, replacements)),
                    Box::new(replace(*v, replacements)),
                ),
                Type::Mapping(k, v) => Type::Mapping(
                    Box::new(replace(*k, replacements)),
                    Box::new(replace(*v, replacements)),
                ),
                Type::Tuple(items) => Type::Tuple(items.into_iter().map(|t| replace(t, replacements)).collect()),
                Type::TupleVar(inner) => Type::TupleVar(Box::new(replace(*inner, replacements))),
                Type::TupleShape(shape) => Type::TupleShape(TupleShape {
                    prefix: shape.prefix.into_iter().map(|t| replace(t, replacements)).collect(),
                    middle: shape.middle.map(|middle| match middle {
                        TupleMiddle::Unbounded(inner) => TupleMiddle::Unbounded(Box::new(replace(*inner, replacements))),
                        TupleMiddle::TypeVarTuple(id) => TupleMiddle::TypeVarTuple(id),
                    }),
                    suffix: shape.suffix.into_iter().map(|t| replace(t, replacements)).collect(),
                }),
                Type::Set(inner) => Type::Set(Box::new(replace(*inner, replacements))),
                Type::FrozenSet(inner) => Type::FrozenSet(Box::new(replace(*inner, replacements))),
                Type::Optional(inner) => Type::Optional(Box::new(replace(*inner, replacements))),
                Type::Union(items) => Type::Union(items.into_iter().map(|t| replace(t, replacements)).collect()),
                Type::Record { name, fields } => Type::Record {
                    name,
                    fields: fields.into_iter().map(|(n, t)| (n, replace(t, replacements))).collect(),
                },
                Type::ValueObject { name, base } => Type::ValueObject {
                    name,
                    base: Box::new(replace(*base, replacements)),
                },
                Type::TypeType(inner) => Type::TypeType(Box::new(replace(*inner, replacements))),
                other => other,
            }
        }

        Some(replace(alias_ty, &replacements))
    }

    fn expand_decl_alias_refs_in_type(
        ty: &Type,
        raw_aliases: &HashMap<String, Type>,
        visiting: &mut HashSet<String>,
    ) -> Type {
        match ty {
            Type::Record { name, fields } if fields.is_empty() && raw_aliases.contains_key(name) => {
                Self::expand_decl_type_alias_body(name, raw_aliases, visiting).unwrap_or_else(|| ty.clone())
            }
            Type::Fun { params, effect, ret } => Type::Fun {
                params: params
                    .iter()
                    .map(|param| Self::expand_decl_alias_refs_in_type(param, raw_aliases, visiting))
                    .collect(),
                effect: effect.clone(),
                ret: Box::new(Self::expand_decl_alias_refs_in_type(ret.as_ref(), raw_aliases, visiting)),
            },
            Type::List(inner) => Type::List(Box::new(Self::expand_decl_alias_refs_in_type(inner.as_ref(), raw_aliases, visiting))),
            Type::Set(inner) => Type::Set(Box::new(Self::expand_decl_alias_refs_in_type(inner.as_ref(), raw_aliases, visiting))),
            Type::FrozenSet(inner) => {
                Type::FrozenSet(Box::new(Self::expand_decl_alias_refs_in_type(inner.as_ref(), raw_aliases, visiting)))
            }
            Type::Optional(inner) => {
                Type::Optional(Box::new(Self::expand_decl_alias_refs_in_type(inner.as_ref(), raw_aliases, visiting)))
            }
            Type::TypeType(inner) => {
                Type::TypeType(Box::new(Self::expand_decl_alias_refs_in_type(inner.as_ref(), raw_aliases, visiting)))
            }
            Type::Dict(key, value) => Type::Dict(
                Box::new(Self::expand_decl_alias_refs_in_type(key.as_ref(), raw_aliases, visiting)),
                Box::new(Self::expand_decl_alias_refs_in_type(value.as_ref(), raw_aliases, visiting)),
            ),
            Type::Mapping(key, value) => Type::Mapping(
                Box::new(Self::expand_decl_alias_refs_in_type(key.as_ref(), raw_aliases, visiting)),
                Box::new(Self::expand_decl_alias_refs_in_type(value.as_ref(), raw_aliases, visiting)),
            ),
            Type::Tuple(items) => Type::Tuple(
                items
                    .iter()
                    .map(|item| Self::expand_decl_alias_refs_in_type(item, raw_aliases, visiting))
                    .collect(),
            ),
            Type::TupleVar(inner) => {
                Type::TupleVar(Box::new(Self::expand_decl_alias_refs_in_type(inner.as_ref(), raw_aliases, visiting)))
            }
            Type::TupleShape(shape) => Type::TupleShape(TupleShape {
                prefix: shape
                    .prefix
                    .iter()
                    .map(|item| Self::expand_decl_alias_refs_in_type(item, raw_aliases, visiting))
                    .collect(),
                middle: match &shape.middle {
                    Some(TupleMiddle::Unbounded(inner)) => Some(TupleMiddle::Unbounded(Box::new(
                        Self::expand_decl_alias_refs_in_type(inner.as_ref(), raw_aliases, visiting),
                    ))),
                    Some(TupleMiddle::TypeVarTuple(id)) => Some(TupleMiddle::TypeVarTuple(*id)),
                    None => None,
                },
                suffix: shape
                    .suffix
                    .iter()
                    .map(|item| Self::expand_decl_alias_refs_in_type(item, raw_aliases, visiting))
                    .collect(),
            }),
            Type::Union(items) => Type::Union(
                items
                    .iter()
                    .map(|item| Self::expand_decl_alias_refs_in_type(item, raw_aliases, visiting))
                    .collect(),
            ),
            Type::ValueObject { name, base } => Type::ValueObject {
                name: name.clone(),
                base: Box::new(Self::expand_decl_alias_refs_in_type(base.as_ref(), raw_aliases, visiting)),
            },
            Type::Record { name, fields } => Type::Record {
                name: name.clone(),
                fields: fields
                    .iter()
                    .map(|(field_name, field_ty)| {
                        (
                            field_name.clone(),
                            Self::expand_decl_alias_refs_in_type(field_ty, raw_aliases, visiting),
                        )
                    })
                    .collect(),
            },
            _ => ty.clone(),
        }
    }

    fn type_contains_alias_name(ty: &Type, name: &str) -> bool {
        match ty {
            Type::Record { name: record_name, fields } => {
                record_name == name || fields.iter().any(|(_, field_ty)| Self::type_contains_alias_name(field_ty, name))
            }
            Type::Fun { params, ret, .. } => {
                params.iter().any(|param| Self::type_contains_alias_name(param, name))
                    || Self::type_contains_alias_name(ret, name)
            }
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => Self::type_contains_alias_name(inner, name),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                Self::type_contains_alias_name(key, name) || Self::type_contains_alias_name(value, name)
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().any(|item| Self::type_contains_alias_name(item, name))
            }
            Type::TupleShape(shape) => {
                shape.prefix.iter().any(|item| Self::type_contains_alias_name(item, name))
                    || shape.suffix.iter().any(|item| Self::type_contains_alias_name(item, name))
                    || match &shape.middle {
                        Some(TupleMiddle::Unbounded(inner)) => Self::type_contains_alias_name(inner, name),
                        _ => false,
                    }
            }
            Type::ValueObject { base, .. } => Self::type_contains_alias_name(base, name),
            _ => false,
        }
    }

    fn expand_alias_refs_for_check(
        &self,
        ty: &Type,
        remaining_depth: usize,
        visiting: &mut Vec<String>,
    ) -> Type {
        if remaining_depth == 0 {
            return ty.clone();
        }
        match ty {
            Type::Record { name, fields } => {
                if let Some(alias_ty) = self.type_alias_types.get(name) {
                    let base = if fields.is_empty() {
                        alias_ty.clone()
                    } else if let Some(type_args) = Self::record_specialization_args(fields) {
                        self.specialize_type_alias_with_args(name, alias_ty.clone(), &type_args)
                            .unwrap_or_else(|| ty.clone())
                    } else {
                        ty.clone()
                    };
                    if visiting.iter().any(|seen| seen == name) {
                        // For recursive aliases, unfold exactly one level but avoid recursing again.
                        return base;
                    }
                    visiting.push(name.clone());
                    let expanded = if base == *ty {
                        base
                    } else {
                        self.expand_alias_refs_for_check(&base, remaining_depth - 1, visiting)
                    };
                    visiting.pop();
                    expanded
                } else {
                    Type::Record {
                        name: name.clone(),
                        fields: fields
                            .iter()
                            .map(|(field_name, field_ty)| {
                                (
                                    field_name.clone(),
                                    self.expand_alias_refs_for_check(field_ty, remaining_depth, visiting),
                                )
                            })
                            .collect(),
                    }
                }
            }
            Type::Fun { params, effect, ret } => Type::Fun {
                params: params
                    .iter()
                    .map(|param| self.expand_alias_refs_for_check(param, remaining_depth, visiting))
                    .collect(),
                effect: effect.clone(),
                ret: Box::new(self.expand_alias_refs_for_check(ret, remaining_depth, visiting)),
            },
            Type::List(inner) => Type::List(Box::new(self.expand_alias_refs_for_check(inner, remaining_depth, visiting))),
            Type::Set(inner) => Type::Set(Box::new(self.expand_alias_refs_for_check(inner, remaining_depth, visiting))),
            Type::FrozenSet(inner) => {
                Type::FrozenSet(Box::new(self.expand_alias_refs_for_check(inner, remaining_depth, visiting)))
            }
            Type::Optional(inner) => {
                Type::Optional(Box::new(self.expand_alias_refs_for_check(inner, remaining_depth, visiting)))
            }
            Type::TypeType(inner) => {
                Type::TypeType(Box::new(self.expand_alias_refs_for_check(inner, remaining_depth, visiting)))
            }
            Type::TupleVar(inner) => {
                Type::TupleVar(Box::new(self.expand_alias_refs_for_check(inner, remaining_depth, visiting)))
            }
            Type::Dict(key, value) => Type::Dict(
                Box::new(self.expand_alias_refs_for_check(key, remaining_depth, visiting)),
                Box::new(self.expand_alias_refs_for_check(value, remaining_depth, visiting)),
            ),
            Type::Mapping(key, value) => Type::Mapping(
                Box::new(self.expand_alias_refs_for_check(key, remaining_depth, visiting)),
                Box::new(self.expand_alias_refs_for_check(value, remaining_depth, visiting)),
            ),
            Type::Tuple(items) => Type::Tuple(
                items
                    .iter()
                    .map(|item| self.expand_alias_refs_for_check(item, remaining_depth, visiting))
                    .collect(),
            ),
            Type::Union(items) => Type::Union(
                items
                    .iter()
                    .map(|item| self.expand_alias_refs_for_check(item, remaining_depth, visiting))
                    .collect(),
            ),
            Type::TupleShape(shape) => Type::TupleShape(TupleShape {
                prefix: shape
                    .prefix
                    .iter()
                    .map(|item| self.expand_alias_refs_for_check(item, remaining_depth, visiting))
                    .collect(),
                middle: match &shape.middle {
                    Some(TupleMiddle::Unbounded(inner)) => Some(TupleMiddle::Unbounded(Box::new(
                        self.expand_alias_refs_for_check(inner, remaining_depth, visiting),
                    ))),
                    Some(TupleMiddle::TypeVarTuple(id)) => Some(TupleMiddle::TypeVarTuple(*id)),
                    None => None,
                },
                suffix: shape
                    .suffix
                    .iter()
                    .map(|item| self.expand_alias_refs_for_check(item, remaining_depth, visiting))
                    .collect(),
            }),
            Type::ValueObject { name, base } => Type::ValueObject {
                name: name.clone(),
                base: Box::new(self.expand_alias_refs_for_check(base, remaining_depth, visiting)),
            },
            _ => ty.clone(),
        }
    }

    fn is_assignable_with_aliases(&self, value: &Type, target: &Type) -> bool {
        let mut value_visiting = Vec::new();
        let mut target_visiting = Vec::new();
        let expanded_value = self.expand_alias_refs_for_check(value, 6, &mut value_visiting);
        let expanded_target = self.expand_alias_refs_for_check(target, 6, &mut target_visiting);
        self.is_annotation_assignable_strict(&expanded_value, &expanded_target)
    }

    fn bidirectional_expected_type(&self, ty: &Type) -> Type {
        match ty {
            Type::Record { name, .. } if self.type_alias_types.contains_key(name) => {
                let mut visiting = Vec::new();
                self.expand_alias_refs_for_check(ty, 6, &mut visiting)
            }
            _ => ty.clone(),
        }
    }

    fn check_class_body_annotated_initializer(
        &mut self,
        _target: &Pattern,
        annot: &TypeAnnot,
        value: &Expr,
        span: Span,
    ) {
        if matches!(value.kind, ExprKind::None) && value.span == span {
            let _ = self.resolve_type_annot_reporting(annot);
            if matches!(&annot.kind, TypeAnnotKind::Named(name) if self.classvar_names.contains(name)) {
                self.errors.push(TypeError::other(
                    "ClassVar without assigned value is not allowed",
                    span,
                ));
            }
            return;
        }
        let annot_ty = self.resolve_type_annot_reporting(annot);
        let saved_expected = self.expected_type.take();
        if !matches!(annot_ty, Type::Unknown | Type::Var(_)) {
            self.expected_type = Some(self.bidirectional_expected_type(&annot_ty));
        }
        let value_ty = self.infer_expr_or_unknown_reporting(value);
        self.expected_type = saved_expected;

        if self.obvious_literal_type_mismatch(&annot_ty, value) {
            let vt = self.subst.resolve_type(&value_ty);
            let at = self.subst.resolve_type(&annot_ty);
            self.errors.push(TypeError::mismatch(
                self.subst.display_type(&at),
                self.subst.display_type(&vt),
                span,
            ));
        }
    }

    fn is_annotation_assignable_strict(&self, value: &Type, target: &Type) -> bool {
        fn known_hashable_value(
            this: &Checker,
            value: &Type,
            subst: &crate::subst::Subst,
            hierarchy: &assignable::ClassHierarchy,
            remaining_depth: usize,
            visiting: &mut Vec<String>,
        ) -> bool {
            let value = subst.resolve_type(value);
            match value {
                Type::None
                | Type::Int
                | Type::Float
                | Type::Complex
                | Type::Bool
                | Type::Str
                | Type::Bytes
                | Type::LiteralString
                | Type::TypeType(_) => true,
                Type::Literal(LiteralValue::Int(_))
                | Type::Literal(LiteralValue::Bool(_))
                | Type::Literal(LiteralValue::Str(_))
                | Type::Literal(LiteralValue::Bytes(_))
                | Type::Literal(LiteralValue::None) => true,
                Type::Tuple(items) => items.iter().all(|item| {
                    known_hashable_value(this, item, subst, hierarchy, remaining_depth, visiting)
                }),
                Type::FrozenSet(inner) => {
                    known_hashable_value(this, inner.as_ref(), subst, hierarchy, remaining_depth, visiting)
                }
                Type::Record { name, .. } => {
                    match this.dataclass_synthesized_hashability(&name) {
                        Some(true) => true,
                        Some(false) => false,
                        None => this.class_infos.get(&name).is_some_and(|info| info.is_enum)
                            || this.lookup_class_method_member(&name, "__hash__").is_some()
                            || hierarchy.is_subclass(&name, "Hashable"),
                    }
                }
                _ => false,
            }
        }

        fn check(
            this: &Checker,
            value: &Type,
            target: &Type,
            subst: &crate::subst::Subst,
            hierarchy: &assignable::ClassHierarchy,
            remaining_depth: usize,
            visiting: &mut Vec<String>,
        ) -> bool {
            let value = subst.resolve_type(value);
            let target = subst.resolve_type(target);
            if value == target {
                return true;
            }
            if remaining_depth > 0 {
                if let Type::Record { name, fields } = &value {
                    if this.type_alias_types.contains_key(name)
                        && (fields.is_empty() || Checker::record_specialization_args(fields).is_some())
                        && !visiting.iter().any(|seen| seen == name)
                    {
                        visiting.push(name.clone());
                        let expanded = this.expand_alias_refs_for_check(&value, remaining_depth, visiting);
                        visiting.pop();
                        if expanded != value {
                            return check(this, &expanded, &target, subst, hierarchy, remaining_depth - 1, visiting);
                        }
                    }
                }
                if let Type::Record { name, fields } = &target {
                    if this.type_alias_types.contains_key(name)
                        && (fields.is_empty() || Checker::record_specialization_args(fields).is_some())
                        && !visiting.iter().any(|seen| seen == name)
                    {
                        visiting.push(name.clone());
                        let expanded = this.expand_alias_refs_for_check(&target, remaining_depth, visiting);
                        visiting.pop();
                        if expanded != target {
                            return check(this, &value, &expanded, subst, hierarchy, remaining_depth - 1, visiting);
                        }
                    }
                }
            }
            if matches!(value, Type::Unknown | Type::Var(_)) || matches!(target, Type::Unknown | Type::Var(_)) {
                return true;
            }
            match (&value, &target) {
                (_, Type::Record { name, .. }) if name == "Hashable" => {
                    known_hashable_value(this, &value, subst, hierarchy, remaining_depth, visiting)
                }
                (Type::Bool, Type::Int | Type::Float | Type::Complex) => true,
                (Type::Int, Type::Float | Type::Complex) => true,
                (Type::Float, Type::Complex) => true,
                (Type::None, Type::Optional(_)) => true,
                (Type::Optional(value_inner), Type::Optional(target_inner)) => {
                    check(this, value_inner, target_inner, subst, hierarchy, remaining_depth, visiting)
                }
                (v, Type::Optional(inner)) => {
                    matches!(v, Type::None) || check(this, v, inner, subst, hierarchy, remaining_depth, visiting)
                }
                (Type::Optional(_), _) => false,
                (Type::List(a), Type::List(b)) => {
                    let left = subst.resolve_type(a);
                    let right = subst.resolve_type(b);
                    if matches!(left, Type::Never)
                        && !matches!(right, Type::Never | Type::Any)
                    {
                        false
                    } else {
                        check(this, a, b, subst, hierarchy, remaining_depth, visiting)
                    }
                }
                (Type::Set(a), Type::Set(b)) => check(this, a, b, subst, hierarchy, remaining_depth, visiting),
                (Type::FrozenSet(a), Type::FrozenSet(b)) => check(this, a, b, subst, hierarchy, remaining_depth, visiting),
                (Type::Dict(k1, v1), Type::Dict(k2, v2))
                | (Type::Dict(k1, v1), Type::Mapping(k2, v2))
                | (Type::Mapping(k1, v1), Type::Dict(k2, v2))
                | (Type::Mapping(k1, v1), Type::Mapping(k2, v2)) => {
                    check(this, k1, k2, subst, hierarchy, remaining_depth, visiting)
                        && check(this, v1, v2, subst, hierarchy, remaining_depth, visiting)
                }
                (Type::Tuple(items), Type::Tuple(items2)) => {
                    items.len() == items2.len()
                        && items.iter().zip(items2.iter()).all(|(a, b)| check(this, a, b, subst, hierarchy, remaining_depth, visiting))
                }
                (Type::Tuple(items), Type::TupleVar(inner)) => {
                    items.iter().all(|item| check(this, item, inner, subst, hierarchy, remaining_depth, visiting))
                }
                (Type::Tuple(items), Type::TupleShape(shape)) => {
                    if items.len() < shape.prefix.len() + shape.suffix.len() {
                        return false;
                    }
                    if !items.iter().take(shape.prefix.len()).zip(shape.prefix.iter()).all(|(v, t)| check(this, v, t, subst, hierarchy, remaining_depth, visiting)) {
                        return false;
                    }
                    if !items[items.len() - shape.suffix.len()..].iter().zip(shape.suffix.iter()).all(|(v, t)| check(this, v, t, subst, hierarchy, remaining_depth, visiting)) {
                        return false;
                    }
                    let middle_items = &items[shape.prefix.len()..items.len() - shape.suffix.len()];
                    match &shape.middle {
                        None => middle_items.is_empty(),
                        Some(TupleMiddle::Unbounded(inner)) => middle_items.iter().all(|item| check(this, item, inner, subst, hierarchy, remaining_depth, visiting)),
                        Some(TupleMiddle::TypeVarTuple(_)) => true,
                    }
                }
                (Type::TupleShape(shape), Type::TupleVar(inner)) => {
                    shape.prefix.iter().all(|item| check(this, item, inner, subst, hierarchy, remaining_depth, visiting))
                        && shape.suffix.iter().all(|item| check(this, item, inner, subst, hierarchy, remaining_depth, visiting))
                        && match &shape.middle {
                            None => true,
                            Some(TupleMiddle::Unbounded(middle)) => check(this, middle, inner, subst, hierarchy, remaining_depth, visiting),
                            Some(TupleMiddle::TypeVarTuple(_)) => true,
                        }
                }
                (Type::TupleVar(a), Type::TupleVar(b)) => check(this, a, b, subst, hierarchy, remaining_depth, visiting),
                (Type::Union(members), target) => members.iter().all(|m| check(this, m, target, subst, hierarchy, remaining_depth, visiting)),
                (value, Type::Union(members)) => members.iter().any(|m| check(this, value, m, subst, hierarchy, remaining_depth, visiting)),
                (Type::Literal(LiteralValue::Int(_)), Type::Int) => true,
                (Type::Literal(LiteralValue::Int(_)), Type::Float) => true,
                (Type::Literal(LiteralValue::Int(_)), Type::Complex) => true,
                (Type::Literal(LiteralValue::Str(_)), Type::Str) => true,
                (Type::Literal(LiteralValue::Bool(_)), Type::Bool) => true,
                (Type::Literal(LiteralValue::Bool(_)), Type::Int) => true,
                (Type::Literal(LiteralValue::Bool(_)), Type::Float) => true,
                (Type::Literal(LiteralValue::Bool(_)), Type::Complex) => true,
                (Type::Literal(LiteralValue::Bytes(_)), Type::Bytes) => true,
                (Type::Literal(LiteralValue::None), Type::None) => true,
                (Type::Any, _) | (_, Type::Any) | (Type::Never, _) => true,
                (Type::List(_), _) | (_, Type::List(_)) => {
                    if this.type_mentions_decl_alias(&value) || this.type_mentions_decl_alias(&target) {
                        false
                    } else {
                        assignable::is_assignable(&value, &target, subst, hierarchy)
                    }
                }
                (Type::Dict(..), _) | (_, Type::Dict(..))
                | (Type::Mapping(..), _) | (_, Type::Mapping(..)) => {
                    if this.type_mentions_decl_alias(&value) || this.type_mentions_decl_alias(&target) {
                        false
                    } else {
                        assignable::is_assignable(&value, &target, subst, hierarchy)
                    }
                }
                _ => assignable::is_assignable(&value, &target, subst, hierarchy),
            }
        }

        let mut visiting = Vec::new();
        check(self, value, target, &self.subst, &self.hierarchy, 8, &mut visiting)
    }

    fn collect_alias_ref_names_in_type(&self, ty: &Type, out: &mut HashSet<String>) {
        match ty {
            Type::Record { name, fields } => {
                if fields.is_empty() && self.type_alias_types.contains_key(name) {
                    out.insert(name.clone());
                }
                for (_, field_ty) in fields {
                    self.collect_alias_ref_names_in_type(field_ty, out);
                }
            }
            Type::Fun { params, ret, .. } => {
                for param in params {
                    self.collect_alias_ref_names_in_type(param, out);
                }
                self.collect_alias_ref_names_in_type(ret, out);
            }
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => self.collect_alias_ref_names_in_type(inner, out),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                self.collect_alias_ref_names_in_type(key, out);
                self.collect_alias_ref_names_in_type(value, out);
            }
            Type::Tuple(items) | Type::Union(items) => {
                for item in items {
                    self.collect_alias_ref_names_in_type(item, out);
                }
            }
            Type::TupleShape(shape) => {
                for item in &shape.prefix {
                    self.collect_alias_ref_names_in_type(item, out);
                }
                if let Some(TupleMiddle::Unbounded(inner)) = &shape.middle {
                    self.collect_alias_ref_names_in_type(inner, out);
                }
                for item in &shape.suffix {
                    self.collect_alias_ref_names_in_type(item, out);
                }
            }
            Type::ValueObject { base, .. } => self.collect_alias_ref_names_in_type(base, out),
            _ => {}
        }
    }

    fn type_mentions_decl_alias(&self, ty: &Type) -> bool {
        let mut refs = HashSet::new();
        self.collect_alias_ref_names_in_type(ty, &mut refs);
        !refs.is_empty()
    }

    fn type_alias_expr_has_unprotected_self_ref_with_guard(
        &self,
        expr: &Expr,
        alias_name: &str,
        guarded: bool,
    ) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => name == alias_name && !guarded,
            ExprKind::Str(text) => {
                let normalized = text
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                !guarded && (normalized == alias_name || normalized.starts_with(&format!("{alias_name}[")))
            }
            ExprKind::Index { obj, index } => {
                let index_guarded = matches!(&obj.kind, ExprKind::Ident(name)
                    if matches!(name.as_str(),
                        "list" | "dict" | "tuple" | "set" | "frozenset"
                            | "Callable" | "Mapping" | "MutableMapping"
                            | "Sequence" | "Iterable" | "Iterator"
                    ));
                self.type_alias_expr_has_unprotected_self_ref_with_guard(obj, alias_name, guarded)
                    || self.type_alias_expr_has_unprotected_self_ref_with_guard(index, alias_name, guarded || index_guarded)
            }
            ExprKind::Tuple(items)
            | ExprKind::List(items)
            | ExprKind::Set(items) => items
                .iter()
                .any(|item| self.type_alias_expr_has_unprotected_self_ref_with_guard(item, alias_name, guarded)),
            ExprKind::Dict(items) => items.iter().any(|(k, v)| {
                self.type_alias_expr_has_unprotected_self_ref_with_guard(k, alias_name, guarded)
                    || self.type_alias_expr_has_unprotected_self_ref_with_guard(v, alias_name, guarded)
            }),
            ExprKind::BinOp { left, right, .. } => {
                self.type_alias_expr_has_unprotected_self_ref_with_guard(left, alias_name, guarded)
                    || self.type_alias_expr_has_unprotected_self_ref_with_guard(right, alias_name, guarded)
            }
            ExprKind::Member { obj, .. }
            | ExprKind::Starred(obj)
            | ExprKind::UnaryOp { operand: obj, .. } => {
                self.type_alias_expr_has_unprotected_self_ref_with_guard(obj, alias_name, guarded)
            }
            _ => false,
        }
    }

    fn type_alias_expr_has_unprotected_self_ref(&self, expr: &Expr, alias_name: &str) -> bool {
        self.type_alias_expr_has_unprotected_self_ref_with_guard(expr, alias_name, false)
    }

    fn annot_contains_named_type_param(annot: &TypeAnnot, params: &HashSet<&str>) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                params.contains(name.as_str())
                    || Self::string_type_expr_contains_named_type_param(name, params)
            }
            TypeAnnotKind::StringExpr(text) => Self::string_type_expr_contains_named_type_param(text, params),
            TypeAnnotKind::Subscript { name, args } => {
                params.contains(name.as_str())
                    || args.iter().any(|arg| Self::annot_contains_named_type_param(arg, params))
            }
            TypeAnnotKind::Union(items) => {
                items.iter().any(|item| Self::annot_contains_named_type_param(item, params))
            }
            TypeAnnotKind::Optional(inner) => Self::annot_contains_named_type_param(inner, params),
            TypeAnnotKind::Callable { params: call_params, ret, .. } => {
                call_params.iter().any(|param| Self::annot_contains_named_type_param(param, params))
                    || Self::annot_contains_named_type_param(ret, params)
            }
            TypeAnnotKind::Unpack(inner) => Self::annot_contains_named_type_param(inner, params),
            TypeAnnotKind::TypeList(items) => {
                items.iter().any(|item| Self::annot_contains_named_type_param(item, params))
            }
            TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => false,
        }
    }

    fn string_type_expr_contains_named_type_param(expr: &str, params: &HashSet<&str>) -> bool {
        let expr = expr.trim();
        if expr.is_empty() {
            return false;
        }
        if params.contains(expr) {
            return true;
        }
        if let Some(parts) = Self::split_top_level_type_expr(expr, '|') {
            return parts.into_iter()
                .any(|part| Self::string_type_expr_contains_named_type_param(&part, params));
        }
        for prefix in ["type[", "Type["] {
            if let Some(inner) = expr.strip_prefix(prefix).and_then(|s| s.strip_suffix(']')) {
                return Self::string_type_expr_contains_named_type_param(inner, params);
            }
        }
        if let Some(open_idx) = expr.find('[') {
            if expr.ends_with(']') {
                let inner = &expr[open_idx + 1..expr.len() - 1];
                if let Some(parts) = Self::split_top_level_type_expr(inner, ',') {
                    return parts.into_iter()
                        .any(|part| Self::string_type_expr_contains_named_type_param(&part, params));
                }
                return Self::string_type_expr_contains_named_type_param(inner, params);
            }
        }
        false
    }

    fn split_top_level_type_expr(input: &str, sep: char) -> Option<Vec<String>> {
        let mut parts = Vec::new();
        let mut depth = 0usize;
        let mut start = 0usize;
        let mut found = false;
        for (idx, ch) in input.char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => depth = depth.saturating_sub(1),
                _ if ch == sep && depth == 0 => {
                    parts.push(input[start..idx].trim().to_string());
                    start = idx + ch.len_utf8();
                    found = true;
                }
                _ => {}
            }
        }
        if found {
            parts.push(input[start..].trim().to_string());
            Some(parts)
        } else {
            None
        }
    }

    fn is_class_symbol_name(&self, name: &str) -> bool {
        self.class_infos.contains_key(name) || self.type_defs.contains_key(name)
    }

    fn class_symbol_expr_name<'a>(&self, expr: &'a Expr) -> Option<(&'a str, Option<&'a Expr>)> {
        match &expr.kind {
            ExprKind::Ident(name) if self.is_class_symbol_name(name) => Some((name.as_str(), None)),
            ExprKind::Index { obj, index } => {
                let ExprKind::Ident(name) = &obj.kind else { return None; };
                if self.is_class_symbol_name(name) {
                    Some((name.as_str(), Some(index)))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn nominal_record_type(&self, name: &str) -> Option<Type> {
        let typedef = self.type_defs.get(name)?;
        if let Some(base) = &typedef.base_type {
            return Some(Type::ValueObject {
                name: name.to_string(),
                base: Box::new(base.clone()),
            });
        }
        Some(Type::Record {
            name: name.to_string(),
            fields: typedef.fields.iter()
                .map(|f| (f.name.clone(), f.ty.clone()))
                .collect(),
        })
    }

    fn specialized_nominal_record_type(&self, name: &str, type_args: Vec<Type>) -> Option<Type> {
        let mut record = self.nominal_record_type(name)?;
        if let (Some(class_info), Type::Record { fields, .. }) = (self.class_infos.get(name), &mut record) {
            if !type_args.is_empty() {
                let type_arg_map = self.specialization_type_arg_map(class_info, &type_args);
                for (_, field_ty) in fields.iter_mut() {
                    *field_ty = self.substitute_type_params(field_ty, &type_arg_map);
                }
            }
        }
        if let Type::Record { fields, .. } = &mut record {
            if !type_args.is_empty() {
                let canonical_type_args = self
                    .class_infos
                    .get(name)
                    .map(|class_info| self.canonical_specialized_type_args(class_info, &type_args))
                    .unwrap_or_else(|| type_args.clone());
                fields.push(("__type_args__".to_string(), Type::Tuple(canonical_type_args)));
            }
        }
        Some(record)
    }

    fn canonical_specialized_type_args(&self, class_info: &ClassInfo, type_args: &[Type]) -> Vec<Type> {
        let mut out = Vec::new();
        let mapped = self.specialization_type_arg_map(class_info, type_args);
        for tp in &class_info.type_params {
            let Some(ty) = mapped.get(&tp.id).cloned() else {
                continue;
            };
            match (tp.kind, ty) {
                (TypeVarKind::TypeVarTuple, Type::Tuple(items)) => out.extend(items),
                (TypeVarKind::TypeVarTuple, other) => out.push(other),
                (_, other) => out.push(other),
            }
        }
        if out.is_empty() { type_args.to_vec() } else { out }
    }

    fn nominal_metatype(&self, name: &str) -> Option<Type> {
        let record = self.nominal_record_type(name)?;
        Some(Type::TypeType(Box::new(record)))
    }

    fn builtin_class_object_type(&self, name: &str) -> Option<Type> {
        if name == "type" {
            return Some(Type::TypeType(Box::new(Type::Any)));
        }
        let inner = match name {
            "int" => Type::Int,
            "float" => Type::Float,
            "str" => Type::Str,
            "bool" => Type::Bool,
            "bytes" => Type::Bytes,
            "tuple" => Type::TupleVar(Box::new(Type::Any)),
            "list" => Type::List(Box::new(Type::Any)),
            "dict" => Type::Dict(Box::new(Type::Any), Box::new(Type::Any)),
            "set" => Type::Set(Box::new(Type::Any)),
            "frozenset" => Type::FrozenSet(Box::new(Type::Any)),
            _ => return None,
        };
        Some(Type::TypeType(Box::new(inner)))
    }

    fn type_args_from_record_fields(&self, fields: &[(String, Type)]) -> Option<Vec<Type>> {
        let ty = fields.iter()
            .find(|(field_name, _)| field_name == "__type_args__")
            .map(|(_, ty)| ty)?;
        match self.subst.resolve_type(ty) {
            Type::Tuple(items) => Some(items),
            _ => None,
        }
    }

    fn is_protocol(&self, name: &str) -> bool {
        self.hierarchy.is_subclass(name, "Protocol")
    }

    fn check_effectdef(&mut self, effect: &uir::EffectDef) -> Result<(), TypeError> {
        let mut ops = Vec::new();

        for op in &effect.operations {
            let param_types: Vec<Type> = op
                .params
                .iter()
                .map(|p| {
                    if let Some(annot) = &p.type_annot {
                        self.resolve_type_annot(annot).unwrap_or(Type::Unknown)
                    } else {
                        Type::Var(self.fresh.fresh_type_var())
                    }
                })
                .collect();

            let ret_ty = if let Some(annot) = &op.return_type {
                self.resolve_type_annot(annot)?
            } else {
                Type::Var(self.fresh.fresh_type_var())
            };

            let op_def = EffectOpDef {
                name: op.name.clone(),
                param_types: param_types.clone(),
                return_type: ret_ty.clone(),
                effect_name: effect.name.clone(),
            };
            ops.push(op_def);

            // Bind operation as function
            let effect_row = EffectRow::Extend {
                label: effect.name.clone(),
                rest: Box::new(EffectRow::Var(self.fresh.fresh_effect_var())),
            };
            let op_type = Type::Fun {
                params: param_types,
                effect: effect_row,
                ret: Box::new(ret_ty),
            };
            self.env.bind(op.name.clone(), op_type, false);
        }

        self.effect_env.register(env::EffectDef {
            name: effect.name.clone(),
            operations: ops,
        });
        Ok(())
    }


    fn push_typeddict_present_key(&mut self, binding_name: &str, key_name: &str) {
        let mut scope = HashMap::new();
        scope.insert(
            binding_name.to_string(),
            HashSet::from([key_name.to_string()]),
        );
        self.typeddict_present_key_scopes.push(scope);
    }

    fn pop_typeddict_present_key(&mut self) {
        let _ = self.typeddict_present_key_scopes.pop();
    }

    fn typeddict_key_known_present(&self, binding_name: &str, key_name: &str) -> bool {
        self.typeddict_present_key_scopes.iter().rev().any(|scope| {
            scope
                .get(binding_name)
                .is_some_and(|keys| keys.contains(key_name))
        })
    }

    fn infer_class_symbol_call_with_types(
        &mut self,
        class_name: &str,
        explicit_type_args: Option<&[Type]>,
        args: &[Expr],
        kwargs: &[(String, Expr)],
        span: Span,
        is_direct_class_symbol_call: bool,
    ) -> Result<Type, TypeError> {
        if self.class_infos.get(class_name).is_some_and(|info| info.is_enum)
            && kwargs.is_empty()
            && args.len() == 1
        {
            let _ = self.infer_expr(&args[0])?;
            return Ok(Type::Record {
                name: class_name.to_string(),
                fields: vec![],
            });
        }
        let class_info = self.class_infos.get(class_name).cloned();
        let saved_expected = self.expected_type.take();
        let mut positional_arg_types = Vec::with_capacity(args.len());
        for (idx, arg) in args.iter().enumerate() {
            self.expected_type = class_info
                .as_ref()
                .filter(|info| info.has_explicit_init)
                .and_then(|info| info.explicit_init_params.get(idx))
                .map(|ty| self.bidirectional_expected_type(&self.subst.resolve_type(ty)))
                .filter(|ty| !matches!(ty, Type::Unknown | Type::Var(_)));
            positional_arg_types.push(self.infer_expr(arg)?);
        }
        let positional_arg_types =
            self.expand_fixed_starred_constructor_arg_types(args, &positional_arg_types);
        let mut named_kwarg_types = Vec::with_capacity(kwargs.len());
        for (name, value) in kwargs {
            self.expected_type = class_info
                .as_ref()
                .filter(|info| info.has_explicit_init)
                .and_then(|info| {
                    info.explicit_init_param_names
                        .iter()
                        .position(|param_name| param_name == name)
                        .and_then(|idx| info.explicit_init_params.get(idx))
                })
                .map(|ty| self.bidirectional_expected_type(&self.subst.resolve_type(ty)))
                .filter(|ty| !matches!(ty, Type::Unknown | Type::Var(_)));
            named_kwarg_types.push((name.clone(), self.infer_expr(value)?));
        }
        self.expected_type = saved_expected;
        self.infer_class_constructor_call(
            class_name,
            explicit_type_args,
            &positional_arg_types,
            &named_kwarg_types,
            span,
            is_direct_class_symbol_call,
        )
    }

    fn expand_fixed_starred_constructor_arg_types(
        &self,
        args: &[Expr],
        positional_arg_types: &[Type],
    ) -> Vec<Type> {
        let mut expanded = Vec::new();
        for (arg, arg_ty) in args.iter().zip(positional_arg_types.iter()) {
            if !matches!(arg.kind, ExprKind::Starred(_)) {
                expanded.push(arg_ty.clone());
                continue;
            }
            let resolved = self.subst.resolve_type(arg_ty);
            if let Some(items) = self.namedtuple_items(&resolved) {
                expanded.extend(items);
                continue;
            }
            match resolved {
                Type::Tuple(items) => expanded.extend(items),
                Type::TupleShape(shape) if shape.middle.is_none() => {
                    expanded.extend(shape.prefix);
                    expanded.extend(shape.suffix);
                }
                _ => expanded.push(arg_ty.clone()),
            }
        }
        expanded
    }

    fn check_repeated_generic_param_consistency(
        &mut self,
        params: &[Type],
        args: &[Type],
        span: Span,
    ) {
        let mut bindings: HashMap<TypeVarId, Type> = HashMap::new();
        for (param, arg) in params.iter().zip(args.iter()) {
            if let Some((expected, got)) = self.collect_repeated_generic_param_conflict(param, arg, &mut bindings) {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&expected),
                    self.subst.display_type(&got),
                    span,
                ));
                return;
            }
        }
    }

    fn repeated_generic_bindings_compatible(&self, left: &Type, right: &Type) -> bool {
        match (self.subst.resolve_type(left), self.subst.resolve_type(right)) {
            (Type::List(_), Type::List(_))
            | (Type::Set(_), Type::Set(_))
            | (Type::FrozenSet(_), Type::FrozenSet(_))
            | (Type::Dict(_, _), Type::Dict(_, _))
            | (Type::Mapping(_, _), Type::Mapping(_, _)) => {}
            (Type::List(_), _)
            | (_, Type::List(_))
            | (Type::Set(_), _)
            | (_, Type::Set(_))
            | (Type::FrozenSet(_), _)
            | (_, Type::FrozenSet(_))
            | (Type::Dict(_, _), _)
            | (_, Type::Dict(_, _))
            | (Type::Mapping(_, _), _)
            | (_, Type::Mapping(_, _)) => return false,
            _ => {}
        }
        if self.nominal_type_args_conflict(left, right) {
            return false;
        }
        Self::assert_type_equivalent(left, right)
            || assignable::is_assignable(left, right, &self.subst, &self.hierarchy)
            || assignable::is_assignable(right, left, &self.subst, &self.hierarchy)
    }

    fn remap_constructor_callable_kwargs(
        &mut self,
        declared_params: &[Type],
        param_names: &[String],
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Option<Vec<Type>> {
        if param_names.len() != declared_params.len() {
            return None;
        }
        let mut ordered: Vec<Option<Type>> = vec![None; declared_params.len()];
        for (idx, arg_ty) in positional_arg_types.iter().enumerate() {
            let Some(slot) = ordered.get_mut(idx) else {
                return None;
            };
            *slot = Some(arg_ty.clone());
        }
        for (kw_name, kw_ty) in named_kwarg_types {
            let Some(idx) = param_names.iter().position(|param_name| param_name == kw_name) else {
                self.errors.push(TypeError::other(
                    format!("unexpected keyword argument '{}'", kw_name),
                    span,
                ));
                return None;
            };
            if ordered[idx].is_some() {
                self.errors.push(TypeError::other(
                    format!("multiple values for argument '{}'", kw_name),
                    span,
                ));
                return None;
            }
            ordered[idx] = Some(kw_ty.clone());
        }
        if ordered.iter().all(|arg| arg.is_some()) {
            let ordered_args: Vec<Type> = ordered.into_iter().flatten().collect();
            for (arg_ty, param_ty) in ordered_args.iter().zip(declared_params.iter()) {
                let arg_resolved = self.subst.resolve_type(arg_ty);
                let param_resolved = self.subst.resolve_type(param_ty);
                if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(arg_ty, param_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&param_resolved),
                        self.subst.display_type(&arg_resolved),
                        span,
                    ));
                    return Some(ordered_args);
                }
            }
            self.check_repeated_generic_param_consistency(declared_params, &ordered_args, span);
            Some(ordered_args)
        } else {
            None
        }
    }

    fn collect_repeated_generic_param_conflict(
        &self,
        param: &Type,
        arg: &Type,
        bindings: &mut HashMap<TypeVarId, Type>,
    ) -> Option<(Type, Type)> {
        let param = self.subst.resolve_type(param);
        let arg = self.subst.resolve_type(arg);
        match (&param, &arg) {
            (Type::Var(id), _) => {
                if let Some(bound) = bindings.get(id) {
                    if !self.repeated_generic_bindings_compatible(bound, &arg) {
                        return Some((bound.clone(), arg));
                    }
                } else if !matches!(arg, Type::Unknown | Type::Var(_)) {
                    bindings.insert(*id, arg);
                }
                None
            }
            (Type::List(p), Type::List(a))
            | (Type::Set(p), Type::Set(a))
            | (Type::FrozenSet(p), Type::FrozenSet(a))
            | (Type::Optional(p), Type::Optional(a))
            | (Type::TupleVar(p), Type::TupleVar(a))
            | (Type::TypeType(p), Type::TypeType(a)) => {
                self.collect_repeated_generic_param_conflict(p, a, bindings)
            }
            (Type::Dict(pk, pv), Type::Dict(ak, av)) => {
                self.collect_repeated_generic_param_conflict(pk, ak, bindings)
                    .or_else(|| self.collect_repeated_generic_param_conflict(pv, av, bindings))
            }
            (Type::Tuple(ps), Type::Tuple(as_)) if ps.len() == as_.len() => {
                for (p, a) in ps.iter().zip(as_.iter()) {
                    if let Some(conflict) = self.collect_repeated_generic_param_conflict(p, a, bindings) {
                        return Some(conflict);
                    }
                }
                None
            }
            (Type::Tuple(ps), Type::Tuple(as_))
                if ps.len() == 1
                    && matches!(
                        ps.first(),
                        Some(Type::TupleShape(TupleShape {
                            prefix,
                            middle: Some(TupleMiddle::TypeVarTuple(_)),
                            suffix
                        })) if prefix.is_empty() && suffix.is_empty()
                    ) =>
            {
                self.collect_repeated_generic_param_conflict(&ps[0], &Type::Tuple(as_.clone()), bindings)
            }
            (Type::TupleShape(shape), Type::Tuple(as_)) => {
                let min_len = shape.prefix.len() + shape.suffix.len();
                if as_.len() < min_len {
                    return None;
                }
                for (p, a) in shape.prefix.iter().zip(as_.iter().take(shape.prefix.len())) {
                    if let Some(conflict) = self.collect_repeated_generic_param_conflict(p, a, bindings) {
                        return Some(conflict);
                    }
                }
                let suffix_start = as_.len() - shape.suffix.len();
                for (p, a) in shape.suffix.iter().zip(as_[suffix_start..].iter()) {
                    if let Some(conflict) = self.collect_repeated_generic_param_conflict(p, a, bindings) {
                        return Some(conflict);
                    }
                }
                match &shape.middle {
                    None => None,
                    Some(TupleMiddle::Unbounded(inner)) => {
                        for a in &as_[shape.prefix.len()..suffix_start] {
                            if let Some(conflict) = self.collect_repeated_generic_param_conflict(inner, a, bindings) {
                                return Some(conflict);
                            }
                        }
                        None
                    }
                    Some(TupleMiddle::TypeVarTuple(id)) => {
                        let captured = Type::Tuple(as_[shape.prefix.len()..suffix_start].to_vec());
                        if let Some(bound) = bindings.get(id) {
                            if !self.repeated_generic_bindings_compatible(bound, &captured) {
                                return Some((bound.clone(), captured));
                            }
                        } else {
                            bindings.insert(*id, captured);
                        }
                        None
                    }
                }
            }
            (Type::TupleShape(shape), other)
                if shape.prefix.is_empty()
                    && shape.suffix.is_empty()
                    && matches!(shape.middle, Some(TupleMiddle::TypeVarTuple(_))) =>
            {
                self.collect_repeated_generic_param_conflict(
                    &param,
                    &Type::Tuple(vec![other.clone()]),
                    bindings,
                )
            }
            (Type::TupleShape(shape), Type::TupleShape(actual_shape))
                if shape.prefix.is_empty() && shape.suffix.is_empty() =>
            {
                match &shape.middle {
                    Some(TupleMiddle::TypeVarTuple(id)) => {
                        let captured = Type::TupleShape(actual_shape.clone());
                        if let Some(bound) = bindings.get(id) {
                            if !self.repeated_generic_bindings_compatible(bound, &captured) {
                                return Some((bound.clone(), captured));
                            }
                        } else {
                            bindings.insert(*id, captured);
                        }
                        None
                    }
                    Some(TupleMiddle::Unbounded(inner)) => {
                        if let Some(TupleMiddle::Unbounded(actual_inner)) = &actual_shape.middle {
                            self.collect_repeated_generic_param_conflict(inner, actual_inner, bindings)
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            }
            (
                Type::Fun { params: param_params, ret: param_ret, .. },
                Type::Fun { params: arg_params, ret: arg_ret, .. },
            ) => {
                if param_params.len() == 1
                    && matches!(
                        param_params.first(),
                        Some(Type::TupleShape(TupleShape {
                            prefix,
                            middle: Some(TupleMiddle::TypeVarTuple(_)),
                            suffix
                        })) if prefix.is_empty() && suffix.is_empty()
                    )
                {
                    if let Some(conflict) = self.collect_repeated_generic_param_conflict(
                        &param_params[0],
                        &Type::Tuple(arg_params.clone()),
                        bindings,
                    ) {
                        return Some(conflict);
                    }
                } else if let Some(vararg_index) = param_params.iter().position(|param| {
                    matches!(
                        param,
                        Type::Var(id)
                            if self
                                .type_var_defs
                                .get(id)
                                .is_some_and(|def| matches!(def.kind, TypeVarKind::TypeVarTuple))
                    )
                }) {
                    let prefix = &param_params[..vararg_index];
                    let suffix = &param_params[vararg_index + 1..];
                    if arg_params.len() < prefix.len() + suffix.len() {
                        return None;
                    }
                    for (param_param, arg_param) in prefix.iter().zip(arg_params.iter().take(prefix.len())) {
                        if let Some(conflict) =
                            self.collect_repeated_generic_param_conflict(param_param, arg_param, bindings)
                        {
                            return Some(conflict);
                        }
                    }
                    let suffix_start = arg_params.len() - suffix.len();
                    for (param_param, arg_param) in suffix.iter().zip(arg_params[suffix_start..].iter()) {
                        if let Some(conflict) =
                            self.collect_repeated_generic_param_conflict(param_param, arg_param, bindings)
                        {
                            return Some(conflict);
                        }
                    }
                    let Type::Var(variadic_id) = param_params[vararg_index] else {
                        return None;
                    };
                    let captured = Type::Tuple(arg_params[prefix.len()..suffix_start].to_vec());
                    if let Some(bound) = bindings.get(&variadic_id) {
                        if !self.repeated_generic_bindings_compatible(bound, &captured) {
                            return Some((bound.clone(), captured));
                        }
                    } else {
                        bindings.insert(variadic_id, captured);
                    }
                } else if param_params.len() == arg_params.len() {
                    for (param_param, arg_param) in param_params.iter().zip(arg_params.iter()) {
                        if let Some(conflict) =
                            self.collect_repeated_generic_param_conflict(param_param, arg_param, bindings)
                        {
                            return Some(conflict);
                        }
                    }
                } else {
                    return None;
                }
                self.collect_repeated_generic_param_conflict(param_ret, arg_ret, bindings)
            }
            (Type::Record { fields: pfields, .. }, Type::Record { fields: afields, .. }) => {
                let p_type_args = pfields
                    .iter()
                    .find(|(name, _)| name == "__type_args__")
                    .map(|(_, ty)| ty.clone());
                let a_type_args = afields
                    .iter()
                    .find(|(name, _)| name == "__type_args__")
                    .map(|(_, ty)| ty.clone());
                if let (Some(pty), Some(aty)) = (p_type_args, a_type_args) {
                    if let Some(conflict) =
                        self.collect_repeated_generic_param_conflict(&pty, &aty, bindings)
                    {
                        return Some(conflict);
                    }
                }
                for ((_, pty), (_, aty)) in pfields.iter().zip(afields.iter()) {
                    if matches!(pty, Type::Unknown) || matches!(aty, Type::Unknown) {
                        continue;
                    }
                    if let Some(conflict) = self.collect_repeated_generic_param_conflict(pty, aty, bindings) {
                        return Some(conflict);
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn check_direct_function_meta_call(
        &mut self,
        meta: &OverloadSigMeta,
        declared_params: &[Type],
        arg_exprs: &[Expr],
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        arg_is_starred: &[bool],
        span: Span,
    ) {
        if arg_is_starred.iter().any(|is_starred| *is_starred) {
            return;
        }
        let Some(varargs_index) = meta.varargs_index else {
            return;
        };
        if varargs_index >= declared_params.len() || varargs_index >= meta.params.len() {
            return;
        }
        let varargs_meta = &meta.params[varargs_index];
        let varargs_ty = &declared_params[varargs_index];

        if positional_arg_types.len() < varargs_index {
            return;
        }

        for (arg_ty, param_ty) in positional_arg_types
            .iter()
            .take(varargs_index)
            .zip(declared_params.iter().take(varargs_index))
        {
            let arg_resolved = self.subst.resolve_type(arg_ty);
            let param_resolved = self.subst.resolve_type(param_ty);
            if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && !assignable::is_assignable(arg_ty, param_ty, &self.subst, &self.hierarchy)
            {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&param_resolved),
                    self.subst.display_type(&arg_resolved),
                    span,
                ));
                return;
            }
        }

        let trailing = &positional_arg_types[varargs_index..];
        if varargs_meta.annotation_unpack {
            let actual = Type::Tuple(trailing.to_vec());
            let actual_resolved = self.subst.resolve_type(&actual);
            let param_resolved = self.subst.resolve_type(varargs_ty);
            if !matches!(actual_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && !assignable::is_assignable(&actual, varargs_ty, &self.subst, &self.hierarchy)
            {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&param_resolved),
                    self.subst.display_type(&actual_resolved),
                    span,
                ));
                return;
            }
        } else if !trailing.is_empty() {
            for arg_ty in trailing {
                let arg_resolved = self.subst.resolve_type(arg_ty);
                let param_resolved = self.subst.resolve_type(varargs_ty);
                if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(arg_ty, varargs_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&param_resolved),
                        self.subst.display_type(&arg_resolved),
                        span,
                    ));
                    return;
                }
            }
            let repeated_params = vec![varargs_ty.clone(); trailing.len()];
            self.check_repeated_generic_param_consistency(&repeated_params, trailing, span);
        }

        for (kw_name, kw_ty) in named_kwarg_types {
            if kw_name == "**" {
                continue;
            }
            let Some(param_index) = meta.params.iter().position(|param| {
                param.name.as_deref() == Some(kw_name.as_str())
                    && !matches!(
                        param.kind,
                        uir::ParamKind::PositionalOnly | uir::ParamKind::Args | uir::ParamKind::Kwargs
                    )
            }) else {
                continue;
            };
            if let Some(param_ty) = declared_params.get(param_index) {
                let kw_resolved = self.subst.resolve_type(kw_ty);
                let param_resolved = self.subst.resolve_type(param_ty);
                if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(kw_ty, param_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&param_resolved),
                        self.subst.display_type(&kw_resolved),
                        span,
                    ));
                    return;
                }
            }
        }

        if meta.varargs_index == Some(1)
            && meta.has_varkwargs
            && !arg_is_starred.iter().any(|is_starred| *is_starred)
            && !positional_arg_types.is_empty()
            && let Some(source_sig) = arg_exprs.first().and_then(|expr| self.callable_signature_from_expr(expr))
            && let Some(Type::Fun { params, .. }) = declared_params.first().map(|ty| self.subst.resolve_type(ty))
            && let Some(Type::Var(paramspec_id)) = params.last()
            && self
                .type_var_defs
                .get(&paramspec_id)
                .is_some_and(|def| matches!(def.kind, TypeVarKind::ParamSpec))
            && let Some(bound_params) =
                self.strip_callable_signature_prefix(&source_sig, &params[..params.len().saturating_sub(1)])
        {
            let temp_meta = OverloadSigMeta {
                min_arity: bound_params
                    .iter()
                    .filter(|param| {
                        !param.has_default
                            && !matches!(param.kind, ParamKind::Args | ParamKind::Kwargs)
                    })
                    .count(),
                max_arity: if bound_params.iter().any(|param| matches!(param.kind, ParamKind::Args)) {
                    None
                } else {
                    Some(
                        bound_params
                            .iter()
                            .filter(|param| !matches!(param.kind, ParamKind::Kwargs))
                            .count(),
                    )
                },
                has_varargs: bound_params.iter().any(|param| matches!(param.kind, ParamKind::Args)),
                has_varkwargs: bound_params.iter().any(|param| matches!(param.kind, ParamKind::Kwargs)),
                varargs_index: bound_params.iter().position(|param| matches!(param.kind, ParamKind::Args)),
                params: bound_params
                    .iter()
                    .map(|param| OverloadParamMeta {
                        name: param.name.clone(),
                        kind: match param.kind {
                            ParamKind::Positional => uir::ParamKind::Positional,
                            ParamKind::PositionalOnly => uir::ParamKind::PositionalOnly,
                            ParamKind::KeywordOnly => uir::ParamKind::KeywordOnly,
                            ParamKind::Args => uir::ParamKind::Args,
                            ParamKind::Kwargs => uir::ParamKind::Kwargs,
                        },
                        has_default: param.has_default,
                        annotation_unpack: false,
                        paramspec_component: None,
                        literal_bool: None,
                        default_bool: None,
                    })
                    .collect(),
                generator_sig: None,
                is_deprecated: false,
            };
            let temp_sig = Type::Fun {
                params: bound_params.iter().map(|param| param.ty.clone()).collect(),
                effect: EffectRow::Empty,
                ret: Box::new(source_sig.ret.clone()),
            };
            if !self.overload_signature_matches(
                &temp_sig,
                Some(temp_meta),
                &positional_arg_types[1..],
                &arg_is_starred[1..positional_arg_types.len()],
                named_kwarg_types,
            ) {
                self.errors.push(TypeError::other(
                    "call does not match callable signature",
                    span,
                ));
            }
        }
    }


    // ── Broadcasting ──

    /// Compute numpy-style broadcast dimensions for two tensors.
    ///
    /// Rules:
    /// - Pad the shorter shape with 1s on the left to match ranks
    /// - For each dimension pair: both equal, or one must be 1
    /// - Result dimension is the max of the two
    fn broadcast_dims(
        &mut self,
        left: &[NatType],
        right: &[NatType],
        span: Span,
    ) -> Result<Vec<NatType>, TypeError> {
        let max_rank = left.len().max(right.len());

        // Pad shorter side with Lit(1) on the left
        let pad_left = max_rank - left.len();
        let pad_right = max_rank - right.len();

        let mut result = Vec::with_capacity(max_rank);

        for i in 0..max_rank {
            let l = if i < pad_left {
                &NatType::Lit(1)
            } else {
                &left[i - pad_left]
            };
            let r = if i < pad_right {
                &NatType::Lit(1)
            } else {
                &right[i - pad_right]
            };

            let lr = self.subst.resolve_nat(l);
            let rr = self.subst.resolve_nat(r);

            let dim = match (&lr, &rr) {
                // Both literals — check compatibility
                (NatType::Lit(a), NatType::Lit(b)) => {
                    if a == b {
                        NatType::Lit(*a)
                    } else if *a == 1 {
                        NatType::Lit(*b)
                    } else if *b == 1 {
                        NatType::Lit(*a)
                    } else {
                        return Err(TypeError::mismatch(
                            self.subst.display_type(&Type::Tensor(left.to_vec())),
                            self.subst.display_type(&Type::Tensor(right.to_vec())),
                            span,
                        ));
                    }
                }
                // One is Lit(1) — take the other
                (NatType::Lit(1), _) => rr.clone(),
                (_, NatType::Lit(1)) => lr.clone(),
                // Unknown — compatible with anything
                (NatType::Unknown, _) | (_, NatType::Unknown) => NatType::Unknown,
                // Same variable — keep as-is
                (NatType::Var(a), NatType::Var(b)) if a == b => lr.clone(),
                // Otherwise — try unification (dims must be equal)
                _ => {
                    let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                    u.unify_nat(&lr, &rr, span)?;
                    self.subst.resolve_nat(&lr)
                }
            };
            result.push(dim);
        }

        Ok(result)
    }

    // ── Helpers ──

    fn infer_block(&mut self, stmts: &[Stmt]) -> Result<Type, TypeError> {
        let mut last_ty = Type::None;
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Expr(e) => {
                    match self.infer_expr(e) {
                        Ok(ty) => last_ty = ty,
                        Err(e) => {
                            match &e.kind {
                                TypeErrorKind::ArityMismatch { .. } => self.errors.push(e),
                                TypeErrorKind::Other(msg)
                                    if msg.contains("has no attribute")
                                        || msg.contains("cannot access attribute")
                                        || msg.contains("may not be present")
                                        || msg.contains("not a valid argument to type[]")
                                        || msg.contains("tuple index out of range") =>
                                {
                                    self.errors.push(e)
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {
                    if let Err(e) = self.check_stmt(stmt) {
                        self.errors.push(e);
                    }
                }
            }
        }
        Ok(last_ty)
    }

    fn rebind_member_self_type(&self, member: &MemberInfo, ty: &Type, receiver_ty: &Type) -> Type {
        if !member.contains_self_type {
            return ty.clone();
        }
        self.rebind_inherited_constructor_self_type(ty, &member.defined_in, receiver_ty)
    }

    fn specialize_member_type_for_receiver(
        &self,
        member: &MemberInfo,
        ty: &Type,
        receiver_ty: &Type,
    ) -> Type {
        fn visit(
            this: &Checker,
            class_name: &str,
            current_map: &HashMap<TypeVarId, Type>,
            target_defined_in: &str,
            seen: &mut HashSet<String>,
        ) -> Option<HashMap<TypeVarId, Type>> {
            if !seen.insert(class_name.to_string()) {
                return None;
            }
            let class_info = this.class_infos.get(class_name)?;
            if class_name == target_defined_in {
                return Some(current_map.clone());
            }
            for base_ty in &class_info.base_types {
                let substituted_base = this.substitute_type_params(base_ty, current_map);
                let Type::Record { name: base_name, fields } = this.subst.resolve_type(&substituted_base) else {
                    continue;
                };
                let Some(base_info) = this.class_infos.get(&base_name) else {
                    continue;
                };
                let mut base_map = HashMap::new();
                if let Some(type_args) = this.type_args_from_record_fields(&fields) {
                    for (tp, arg_ty) in base_info.type_params.iter().zip(type_args.iter()) {
                        base_map.insert(tp.id, arg_ty.clone());
                    }
                }
                if let Some(found) = visit(this, &base_name, &base_map, target_defined_in, seen) {
                    return Some(found);
                }
            }
            None
        }

        let Type::Record { name: receiver_name, fields } = self.subst.resolve_type(receiver_ty) else {
            return ty.clone();
        };
        let Some(receiver_info) = self.class_infos.get(&receiver_name) else {
            return ty.clone();
        };
        let mut receiver_map = HashMap::new();
        if let Some(type_args) = self.type_args_from_record_fields(&fields) {
            for (tp, arg_ty) in receiver_info.type_params.iter().zip(type_args.iter()) {
                receiver_map.insert(tp.id, arg_ty.clone());
            }
        }
        let mut seen = HashSet::new();
        if let Some(type_arg_map) = visit(self, &receiver_name, &receiver_map, &member.defined_in, &mut seen) {
            self.substitute_type_params(ty, &type_arg_map)
        } else {
            ty.clone()
        }
    }

    fn parse_namedtuple_field_names(&self, expr: &Expr) -> Option<Vec<String>> {
        match &expr.kind {
            ExprKind::Str(spec) => Some(spec
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .filter(|part| !part.is_empty())
                .map(|part| part.trim().to_string())
                .collect()),
            ExprKind::List(items) | ExprKind::Tuple(items) => items.iter().map(|item| {
                if let ExprKind::Str(name) = &item.kind {
                    Some(name.clone())
                } else {
                    None
                }
            }).collect(),
            _ => None,
        }
    }

    fn type_form_arg_matches_expr(&self, expr: &Expr, param_ty: &Type) -> Option<Result<(), Type>> {
        let Type::TypeType(expected_inner) = self.subst.resolve_type(param_ty) else {
            return None;
        };
        if matches!(expr.kind, ExprKind::None) {
            return Some(Err(Type::None));
        }
        let actual_inner = self.expr_as_type_form_value(expr)?;
        if self.type_form_assignable(&actual_inner, expected_inner.as_ref()) {
            Some(Ok(()))
        } else {
            Some(Err(actual_inner))
        }
    }

    fn annot_is_typeform(annot: &TypeAnnot) -> bool {
        matches!(&annot.kind, TypeAnnotKind::Named(name) if name == "TypeForm")
            || matches!(&annot.kind, TypeAnnotKind::Subscript { name, .. } if name == "TypeForm")
    }

    fn specialize_type_alias(&self, alias_ty: Type, replacement: Option<Type>) -> Option<Type> {
        fn replace_alias_vars(ty: Type, replacement: &Type) -> Type {
            match ty {
                Type::Var(_) => replacement.clone(),
                Type::Fun { params, effect, ret } => Type::Fun {
                    params: params.into_iter().map(|p| replace_alias_vars(p, replacement)).collect(),
                    effect,
                    ret: Box::new(replace_alias_vars(*ret, replacement)),
                },
                Type::List(inner) => Type::List(Box::new(replace_alias_vars(*inner, replacement))),
                Type::Dict(k, v) => Type::Dict(
                    Box::new(replace_alias_vars(*k, replacement)),
                    Box::new(replace_alias_vars(*v, replacement)),
                ),
                Type::Mapping(k, v) => Type::Mapping(
                    Box::new(replace_alias_vars(*k, replacement)),
                    Box::new(replace_alias_vars(*v, replacement)),
                ),
                Type::Tuple(items) => Type::Tuple(items.into_iter().map(|t| replace_alias_vars(t, replacement)).collect()),
                Type::TupleVar(inner) => Type::TupleVar(Box::new(replace_alias_vars(*inner, replacement))),
                Type::TupleShape(shape) => Type::TupleShape(TupleShape {
                    prefix: shape.prefix.into_iter().map(|t| replace_alias_vars(t, replacement)).collect(),
                    middle: shape.middle.map(|middle| match middle {
                        TupleMiddle::Unbounded(inner) => {
                            TupleMiddle::Unbounded(Box::new(replace_alias_vars(*inner, replacement)))
                        }
                        TupleMiddle::TypeVarTuple(id) => TupleMiddle::TypeVarTuple(id),
                    }),
                    suffix: shape.suffix.into_iter().map(|t| replace_alias_vars(t, replacement)).collect(),
                }),
                Type::Set(inner) => Type::Set(Box::new(replace_alias_vars(*inner, replacement))),
                Type::FrozenSet(inner) => Type::FrozenSet(Box::new(replace_alias_vars(*inner, replacement))),
                Type::Optional(inner) => Type::Optional(Box::new(replace_alias_vars(*inner, replacement))),
                Type::Union(items) => Type::Union(items.into_iter().map(|t| replace_alias_vars(t, replacement)).collect()),
                Type::Record { name, fields } => Type::Record {
                    name,
                    fields: fields
                        .into_iter()
                        .map(|(n, t)| (n, replace_alias_vars(t, replacement)))
                        .collect(),
                },
                Type::ValueObject { name, base } => Type::ValueObject {
                    name,
                    base: Box::new(replace_alias_vars(*base, replacement)),
                },
                Type::TypeType(inner) => Type::TypeType(Box::new(replace_alias_vars(*inner, replacement))),
                other => other,
            }
        }

        let replacement = replacement.unwrap_or(Type::Unknown);
        Some(replace_alias_vars(alias_ty, &replacement))
    }

    // ── Builtins ──

    fn register_builtins(&mut self) {
        let anystr_id = self.fresh.fresh_type_var();
        self.type_vars
            .insert("AnyStr".to_string(), (anystr_id, TypeVarKind::TypeVar));
        self.type_var_defs.insert(
            anystr_id,
            TypeVarDef {
                id: anystr_id,
                name: "AnyStr".to_string(),
                kind: TypeVarKind::TypeVar,
                upper_bound: None,
                constraints: vec![],
                variance: Variance::Invariant,
                default: None,
            },
        );
        self.subst.frozen.insert(anystr_id);
        self.env.bind("AnyStr".to_string(), Type::Var(anystr_id), false);

        // print: (Unknown) -> None — accepts any type
        self.env.bind("print".to_string(), Type::Fun {
            params: vec![Type::Unknown],
            effect: EffectRow::Empty,
            ret: Box::new(Type::None),
        }, false);

        // len: (a) -> int
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("len".to_string(), Type::Fun {
            params: vec![a],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Int),
        }, false);

        // range: variadic (1-3 int args) → list[int]
        // Registered as Unknown so calls with 1, 2, or 3 args all pass.
        self.env.bind("range".to_string(), Type::Unknown, false);

        // int, float, str, bool constructors
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("int".to_string(), Type::Fun {
            params: vec![a],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Int),
        }, false);
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("float".to_string(), Type::Fun {
            params: vec![a],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Float),
        }, false);
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("str".to_string(), Type::Fun {
            params: vec![a],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Str),
        }, false);
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("bool".to_string(), Type::Fun {
            params: vec![a],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Bool),
        }, false);

        // abs, min, max
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("abs".to_string(), Type::Fun {
            params: vec![a.clone()],
            effect: EffectRow::Empty,
            ret: Box::new(a),
        }, false);

        // isinstance: (a, type) -> bool
        let a = Type::Var(self.fresh.fresh_type_var());
        let b = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("isinstance".to_string(), Type::Fun {
            params: vec![a, b],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Bool),
        }, false);

        // type: (a) -> type
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("type".to_string(), Type::Fun {
            params: vec![a],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Var(self.fresh.fresh_type_var())),
        }, false);

        // Math builtins
        for name in &["sqrt", "exp", "log", "sin", "cos", "tan", "tanh", "abs"] {
            self.env.bind(name.to_string(), Type::Fun {
                params: vec![Type::Float],
                effect: EffectRow::Empty,
                ret: Box::new(Type::Float),
            }, false);
        }

        // enumerate: (list[a]) -> list[tuple[int, a]]
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("enumerate".to_string(), Type::Fun {
            params: vec![Type::List(Box::new(a.clone()))],
            effect: EffectRow::Empty,
            ret: Box::new(Type::List(Box::new(Type::Tuple(vec![Type::Int, a])))),
        }, false);

        // zip: (list[a], list[b]) -> list[tuple[a, b]]
        let a = Type::Var(self.fresh.fresh_type_var());
        let b = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("zip".to_string(), Type::Fun {
            params: vec![
                Type::List(Box::new(a.clone())),
                Type::List(Box::new(b.clone())),
            ],
            effect: EffectRow::Empty,
            ret: Box::new(Type::List(Box::new(Type::Tuple(vec![a, b])))),
        }, false);

        // map, filter
        let a = Type::Var(self.fresh.fresh_type_var());
        let b = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("map".to_string(), Type::Fun {
            params: vec![
                Type::Fun {
                    params: vec![a.clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(b.clone()),
                },
                Type::List(Box::new(a)),
            ],
            effect: EffectRow::Empty,
            ret: Box::new(Type::List(Box::new(b))),
        }, false);

        // sorted, reversed
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("sorted".to_string(), Type::Fun {
            params: vec![Type::List(Box::new(a.clone()))],
            effect: EffectRow::Empty,
            ret: Box::new(Type::List(Box::new(a))),
        }, false);

        // input: () -> str
        self.env.bind("input".to_string(), Type::Fun {
            params: vec![],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Str),
        }, false);

        // open: (str) -> a (simplified)
        self.env.bind("open".to_string(), Type::Fun {
            params: vec![Type::Str],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Var(self.fresh.fresh_type_var())),
        }, false);

        // min, max: (a, a) -> a  (simplified — actually variadic)
        for name in &["min", "max"] {
            let a = Type::Var(self.fresh.fresh_type_var());
            self.env.bind(name.to_string(), Type::Fun {
                params: vec![a.clone(), a.clone()],
                effect: EffectRow::Empty,
                ret: Box::new(a),
            }, false);
        }

        // round: variadic (1-2 args) → float
        // Registered as Unknown so calls pass through without arity errors.
        // The actual function accepts round(x) or round(x, ndigits).
        self.env.bind("round".to_string(), Type::Unknown, false);
        self.env.bind("overload".to_string(), Type::Unknown, false);

        // load_mnist: () -> Unknown (tuple of arrays, expanded by transpiler)
        self.env.bind("load_mnist".to_string(), Type::Fun {
            params: vec![],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Unknown),
        }, false);

        // set: (iterable) -> Unknown (set type)
        self.env.bind("set".to_string(), Type::Fun {
            params: vec![Type::Unknown],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Unknown),
        }, false);

        // list: (iterable) -> list[Unknown]
        self.env.bind("list".to_string(), Type::Fun {
            params: vec![Type::Unknown],
            effect: EffectRow::Empty,
            ret: Box::new(Type::List(Box::new(Type::Unknown))),
        }, false);

        // random module — bind as Unknown so random.random(), random.choice() etc. resolve
        self.env.bind("random".to_string(), Type::Unknown, false);

        // np — register dimension-aware numpy stubs from .pyi file
        let numpy_pyi = include_str!("../../../stubs/numpy.pyi");
        crate::pyi_parser::register_pyi_stubs(self, "np", numpy_pyi);
        // Keep np itself as Unknown for any unstubbed member accesses
        self.env.bind("np".to_string(), Type::Unknown, false);

        // ── Additional Python builtins for conformance ──

        // assert_type, reveal_type, cast — from typing but often used unqualified
        // Using Unknown params to avoid polymorphism issues (no let-generalization yet)
        self.env.bind("assert_type".to_string(), Type::Unknown, false);
        self.env.bind("reveal_type".to_string(), Type::Unknown, false);
        self.env.bind("cast".to_string(), Type::Unknown, false);

        // Variadic / polymorphic builtins — registered as Unknown because
        // we don't have let-generalization yet, so Type::Var gets fixed on first call.
        for name in &[
            "next", "iter", "reversed", "filter", "hash", "id", "repr",
            "super", "any", "all", "callable", "sum", "divmod",
        ] {
            self.env.bind(name.to_string(), Type::Unknown, false);
        }

        // getattr, setattr, hasattr, delattr
        self.env.bind("getattr".to_string(), Type::Unknown, false);
        self.env.bind("setattr".to_string(), Type::Unknown, false);
        self.env.bind("hasattr".to_string(), Type::Fun {
            params: vec![Type::Unknown, Type::Str],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Bool),
        }, false);
        self.env.bind("delattr".to_string(), Type::Unknown, false);

        // property, staticmethod, classmethod — decorators
        self.env.bind("property".to_string(), Type::Unknown, false);
        self.env.bind("staticmethod".to_string(), Type::Unknown, false);
        self.env.bind("classmethod".to_string(), Type::Unknown, false);

        // Exception hierarchy
        for name in &[
            "Exception", "BaseException", "ValueError", "TypeError", "RuntimeError",
            "KeyError", "IndexError", "AttributeError", "StopIteration",
            "NotImplementedError", "OSError", "IOError", "FileNotFoundError",
            "OverflowError", "ZeroDivisionError", "ArithmeticError",
            "LookupError", "NameError", "ImportError", "ModuleNotFoundError",
            "StopAsyncIteration", "GeneratorExit", "SystemExit", "KeyboardInterrupt",
            "AssertionError", "BufferError", "EOFError", "MemoryError",
            "RecursionError", "ReferenceError", "SystemError", "SyntaxError",
            "BaseExceptionGroup", "ExceptionGroup",
            "UnicodeError", "UnicodeDecodeError", "UnicodeEncodeError",
            "Warning", "DeprecationWarning", "UserWarning", "FutureWarning",
            "PendingDeprecationWarning", "RuntimeWarning", "SyntaxWarning",
            "ResourceWarning", "BytesWarning", "UnicodeWarning",
        ] {
            self.env.bind(name.to_string(), Type::Unknown, false);
        }

        // object — base type, Unknown
        self.env.bind("object".to_string(), Type::Unknown, false);

        // tuple, dict, frozenset as callable constructors
        self.env.bind("tuple".to_string(), Type::Unknown, false);
        self.env.bind("dict".to_string(), Type::Unknown, false);
        self.env.bind("frozenset".to_string(), Type::Unknown, false);
        self.env.bind("bytes".to_string(), Type::Unknown, false);
        self.env.bind("bytearray".to_string(), Type::Unknown, false);
        self.env.bind("memoryview".to_string(), Type::Unknown, false);

        // chr, ord
        self.env.bind("chr".to_string(), Type::Fun {
            params: vec![Type::Int],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Str),
        }, false);
        self.env.bind("ord".to_string(), Type::Fun {
            params: vec![Type::Str],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Int),
        }, false);
        self.env.bind("ascii".to_string(), Type::Fun {
            params: vec![Type::Unknown],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Str),
        }, false);
        self.env.bind("hex".to_string(), Type::Fun {
            params: vec![Type::Int],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Str),
        }, false);

        // format
        let a = Type::Var(self.fresh.fresh_type_var());
        self.env.bind("format".to_string(), Type::Fun {
            params: vec![a],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Str),
        }, false);

        // vars, dir, globals, locals
        self.env.bind("vars".to_string(), Type::Unknown, false);
        self.env.bind("dir".to_string(), Type::Unknown, false);
        self.env.bind("globals".to_string(), Type::Unknown, false);
        self.env.bind("locals".to_string(), Type::Unknown, false);

        // eval, exec
        self.env.bind("eval".to_string(), Type::Unknown, false);
        self.env.bind("exec".to_string(), Type::Unknown, false);
        self.env.bind("compile".to_string(), Type::Unknown, false);

        // complex type constructor
        self.env.bind("complex".to_string(), Type::Unknown, false);

        // issubclass
        self.env.bind("issubclass".to_string(), Type::Fun {
            params: vec![Type::Unknown, Type::Unknown],
            effect: EffectRow::Empty,
            ret: Box::new(Type::Bool),
        }, false);

        // slice
        self.env.bind(
            "slice".to_string(),
            Type::TypeType(Box::new(Type::Record { name: "slice".to_string(), fields: vec![] })),
            false,
        );

        // zip — also accept variadic (register as Unknown for flexibility)
        // The typed version above handles 2-arg case; override with Unknown for variadic
        self.env.bind("zip".to_string(), Type::Unknown, false);

        // enumerate — also variadic (start param)
        self.env.bind("enumerate".to_string(), Type::Unknown, false);

        // __name__, __file__
        self.env.bind("__name__".to_string(), Type::Str, false);
        self.env.bind("__file__".to_string(), Type::Str, false);

        // True, False, None already handled as literals, but Ellipsis is a value
        self.env.bind("Ellipsis".to_string(), Type::Unknown, false);

        // NotImplemented (not NotImplementedError — it's a singleton value)
        self.env.bind("NotImplemented".to_string(), Type::Unknown, false);

        // sys module
        self.env.bind("sys".to_string(), Type::Unknown, false);

        // Register builtin generic type parameter counts for arity checking
        // (tuple is variadic, so we skip it; Callable/Union/Optional/etc. are special forms)
        for (name, count) in &[
            ("list", 1), ("dict", 2), ("set", 1), ("frozenset", 1),
            ("Sequence", 1), ("Iterable", 1), ("Iterator", 1), ("Generator", 3),
            ("Mapping", 2), ("MutableMapping", 2),
        ] {
            self.generic_param_count.insert(name.to_string(), *count);
        }
    }

    fn iterable_element_type(&self, ty: &Type) -> Option<Type> {
        match self.subst.resolve_type(ty) {
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::TupleVar(inner) => Some(*inner),
            Type::Tuple(items) => {
                let mut elems = Vec::new();
                for item in items {
                    if matches!(item, Type::Unknown) {
                        continue;
                    }
                    if !elems.iter().any(|existing| Self::types_match(existing, &item)) {
                        elems.push(item);
                    }
                }
                match elems.len() {
                    0 => None,
                    1 => elems.into_iter().next(),
                    _ => Some(Type::Union(elems)),
                }
            }
            Type::Dict(key, _) => Some(*key),
            Type::Str => Some(Type::Str),
            Type::Bytes => Some(Type::Int),
            Type::Union(members) => {
                let mut elems = Vec::new();
                for member in members {
                    let elem = self.iterable_element_type(&member)?;
                    if !elems.iter().any(|existing| Self::types_match(existing, &elem)) {
                        elems.push(elem);
                    }
                }
                match elems.len() {
                    0 => None,
                    1 => elems.into_iter().next(),
                    _ => Some(Type::Union(elems)),
                }
            }
            _ => None,
        }
    }

    fn infer_iter_builtin_result(&self, ty: &Type) -> Type {
        match self.subst.resolve_type(ty) {
            Type::List(_)
            | Type::Tuple(_)
            | Type::TupleVar(_)
            | Type::Set(_)
            | Type::FrozenSet(_)
            | Type::Dict(_, _)
            | Type::Str
            | Type::Bytes => self.subst.resolve_type(ty),
            Type::Union(members) => {
                let mut out = Vec::new();
                for member in members {
                    let iter_ty = self.infer_iter_builtin_result(&member);
                    if matches!(iter_ty, Type::Unknown) {
                        return Type::Unknown;
                    }
                    if !out.iter().any(|existing| Self::types_match(existing, &iter_ty)) {
                        out.push(iter_ty);
                    }
                }
                match out.len() {
                    0 => Type::Unknown,
                    1 => out.into_iter().next().unwrap(),
                    _ => Type::Union(out),
                }
            }
            _ => Type::Unknown,
        }
    }

    fn infer_reversed_builtin_result(&self, ty: &Type) -> Type {
        match self.subst.resolve_type(ty) {
            Type::List(inner) => Type::List(inner),
            Type::Tuple(items) => Type::Tuple(items),
            Type::TupleVar(inner) => Type::TupleVar(inner),
            Type::Str => Type::Str,
            Type::Bytes => Type::Bytes,
            Type::Union(members) => {
                let mut out = Vec::new();
                for member in members {
                    let reversed_ty = self.infer_reversed_builtin_result(&member);
                    if matches!(reversed_ty, Type::Unknown) {
                        return Type::Unknown;
                    }
                    if !out.iter().any(|existing| Self::types_match(existing, &reversed_ty)) {
                        out.push(reversed_ty);
                    }
                }
                match out.len() {
                    0 => Type::Unknown,
                    1 => out.into_iter().next().unwrap(),
                    _ => Type::Union(out),
                }
            }
            _ => Type::Unknown,
        }
    }

    fn field_has_default_value(value: &Expr) -> bool {
        match &value.kind {
            ExprKind::Call { func, kwargs, .. } => {
                if matches!(&func.kind, ExprKind::Ident(name) if name == "field") {
                    kwargs.iter().any(|(name, _)| matches!(name.as_str(), "default" | "default_factory"))
                } else {
                    true
                }
            }
            _ => true,
        }
    }

    fn field_is_excluded_from_init(value: &Expr) -> bool {
        match &value.kind {
            ExprKind::Call { func, kwargs, .. } => {
                if matches!(&func.kind, ExprKind::Ident(name) if name == "field") {
                    kwargs.iter().any(|(name, kw_value)| {
                        name == "init" && matches!(kw_value.kind, ExprKind::Bool(false))
                    })
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn check_namedtuple_definition(&mut self, class: &ClassDef) {
        let Some(class_info) = self.class_infos.get(&class.name) else {
            return;
        };
        let namedtuple_base = class_info.bases.iter().find(|base| {
            self.class_infos.get(*base).is_some_and(|info| info.is_namedtuple)
        }).cloned();

        if class_info.is_namedtuple {
            let non_generic_bases = class.bases.iter().filter(|base| {
                !matches!(&base.kind, ExprKind::Ident(name) if name == "Generic")
                    && !matches!(&base.kind, ExprKind::Index { obj, .. }
                        if matches!(&obj.kind, ExprKind::Ident(name) if name == "Generic"))
            }).count();
            if non_generic_bases > 1 {
                self.errors.push(TypeError::other(
                    "NamedTuple does not support multiple inheritance",
                    class.span,
                ));
            }
        }

        let mut first_default: Option<Span> = None;
        for stmt in &class.body {
            let StmtKind::Assign { target, type_annot, value } = &stmt.kind else { continue; };
            let Pattern::Name(name, _) = target else { continue; };
            let Some(_) = type_annot else { continue; };
            if class_info.is_namedtuple && name.starts_with('_') {
                self.errors.push(TypeError::other(
                    "NamedTuple field names cannot start with '_'",
                    stmt.span,
                ));
            }
            let is_annot_only = matches!(value.kind, ExprKind::None) && value.span == stmt.span;
            if !is_annot_only {
                first_default.get_or_insert(stmt.span);
            } else if class_info.is_namedtuple && first_default.is_some() {
                self.errors.push(TypeError::other(
                    "NamedTuple fields without defaults cannot follow fields with defaults",
                    stmt.span,
                ));
            }
            if let Some(base_name) = &namedtuple_base {
                if self.class_infos.get(base_name)
                    .is_some_and(|base_info| base_info.fields.contains_key(name))
                {
                    self.errors.push(TypeError::other(
                        format!("NamedTuple subclass field '{}' conflicts with base field", name),
                        stmt.span,
                    ));
                }
            }
        }
    }

    fn constructor_target(&mut self, func: &Expr) -> Option<(String, Option<Vec<Type>>)> {
        let (name, maybe_index) = self.class_symbol_expr_name(func)?;
        Some((
            name.to_string(),
            maybe_index.and_then(|index| self.resolve_constructor_type_args(index)),
        ))
    }

    fn resolve_constructor_type_args(&mut self, index: &Expr) -> Option<Vec<Type>> {
        match &index.kind {
            ExprKind::Tuple(items) => items.iter().map(|item| self.expr_as_type(item)).collect(),
            _ => self.expr_as_type(index).map(|ty| vec![ty]),
        }
    }


    fn substitute_type_params(&self, ty: &Type, map: &HashMap<TypeVarId, Type>) -> Type {
        match ty {
            Type::Var(id) => map.get(id).cloned().unwrap_or(Type::Var(*id)),
            Type::Fun { params, effect, ret } => {
                let mut substituted_params = Vec::new();
                for param in params {
                    if let Type::Var(id) = param {
                        if let Some(mapped) = map.get(id) {
                            match mapped {
                                Type::Tuple(items) => {
                                    substituted_params.extend(items.iter().cloned());
                                    continue;
                                }
                                other => {
                                    substituted_params.push(other.clone());
                                    continue;
                                }
                            }
                        }
                    }
                    substituted_params.push(self.substitute_type_params(param, map));
                }
                Type::Fun {
                    params: substituted_params,
                    effect: effect.clone(),
                    ret: Box::new(self.substitute_type_params(ret, map)),
                }
            }
            Type::List(inner) => Type::List(Box::new(self.substitute_type_params(inner, map))),
            Type::Dict(key, value) => Type::Dict(
                Box::new(self.substitute_type_params(key, map)),
                Box::new(self.substitute_type_params(value, map)),
            ),
            Type::Tuple(items) => Type::Tuple(items.iter().map(|item| self.substitute_type_params(item, map)).collect()),
            Type::TupleVar(inner) => Type::TupleVar(Box::new(self.substitute_type_params(inner, map))),
            Type::TupleShape(shape) => {
                let mut prefix: Vec<Type> = shape.prefix.iter().map(|item| self.substitute_type_params(item, map)).collect();
                let mut suffix: Vec<Type> = shape.suffix.iter().map(|item| self.substitute_type_params(item, map)).collect();
                let middle = match &shape.middle {
                    None => None,
                    Some(TupleMiddle::Unbounded(inner)) => {
                        Some(TupleMiddle::Unbounded(Box::new(self.substitute_type_params(inner, map))))
                    }
                    Some(TupleMiddle::TypeVarTuple(id)) => {
                        match map.get(id).map(|mapped| self.substitute_type_params(mapped, map)) {
                            Some(Type::Tuple(items)) => {
                                prefix.extend(items);
                                None
                            }
                            Some(Type::TupleVar(inner)) => Some(TupleMiddle::Unbounded(inner)),
                            Some(Type::TupleShape(expanded)) => {
                                prefix.extend(expanded.prefix);
                                let mut new_suffix = expanded.suffix;
                                new_suffix.extend(suffix);
                                suffix = new_suffix;
                                expanded.middle
                            }
                            Some(other) => Some(TupleMiddle::Unbounded(Box::new(other))),
                            None => Some(TupleMiddle::TypeVarTuple(*id)),
                        }
                    }
                };
                Self::normalize_tuple_type(prefix, middle, suffix)
            }
            Type::Set(inner) => Type::Set(Box::new(self.substitute_type_params(inner, map))),
            Type::FrozenSet(inner) => Type::FrozenSet(Box::new(self.substitute_type_params(inner, map))),
            Type::Optional(inner) => Type::Optional(Box::new(self.substitute_type_params(inner, map))),
            Type::Union(items) => Type::Union(items.iter().map(|item| self.substitute_type_params(item, map)).collect()),
            Type::Record { name, fields } => Type::Record {
                name: name.clone(),
                fields: fields.iter()
                    .map(|(field, field_ty)| (field.clone(), self.substitute_type_params(field_ty, map)))
                    .collect(),
            },
            Type::ValueObject { name, base } => Type::ValueObject {
                name: name.clone(),
                base: Box::new(self.substitute_type_params(base, map)),
            },
            Type::TypeType(inner) => Type::TypeType(Box::new(self.substitute_type_params(inner, map))),
            other => other.clone(),
        }
    }

    fn record_type_has_type_args(&self, ty: &Type) -> bool {
        matches!(ty, Type::Record { fields, .. } if fields.iter().any(|(name, _)| name == "__type_args__"))
    }

    fn class_uses_object_ctor(&self, class_info: &ClassInfo) -> bool {
        if class_info.has_explicit_init
            || class_info.has_explicit_new
            || class_info.is_dataclass
            || !class_info.field_order.is_empty()
        {
            return false;
        }
        for base_name in &class_info.bases {
            let Some(base_info) = self.class_infos.get(base_name) else {
                return false;
            };
            if !self.class_uses_object_ctor(base_info) {
                return false;
            }
        }
        true
    }

    fn infer_typevar_class_object_call(
        &mut self,
        bound: Option<&Type>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Result<Type, TypeError> {
        if let Some(bound_ty) = bound {
            if let Some((class_name, explicit_type_args)) = self.class_symbol_call_target_from_type(bound_ty) {
                return self.infer_class_constructor_call(
                    &class_name,
                    explicit_type_args.as_deref(),
                    positional_arg_types,
                    named_kwarg_types,
                    span,
                    false,
                );
            }
        }
        let total_args = positional_arg_types.len() + named_kwarg_types.len();
        if total_args > 0 {
            self.errors.push(TypeError::arity(0, total_args, span));
        }
        Ok(Type::Unknown)
    }

    fn typevar_class_object_bound(&self, ty: &Type) -> Option<Option<Type>> {
        match self.subst.resolve_type(ty) {
            Type::TypeType(inner) => match inner.as_ref() {
                Type::Var(id) => Some(self.type_var_defs.get(id).and_then(|def| def.upper_bound.as_deref().cloned())),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn typevar_bound_mismatch(&self, param_ty: &Type, arg_ty: &Type) -> bool {
        let Type::Var(id) = param_ty else {
            return false;
        };
        let Some(bound_ty) = self
            .type_var_defs
            .get(id)
            .and_then(|def| def.upper_bound.as_deref())
        else {
            return false;
        };
        let bound_resolved = self.subst.resolve_type(bound_ty);
        let arg_resolved = self.subst.resolve_type(arg_ty);
        if matches!(arg_resolved, Type::Unknown | Type::Var(_)) {
            return false;
        }
        if let Type::Record { name, .. } = &bound_resolved {
            if let Some(ok) = self.type_satisfies_known_protocol_bound(&arg_resolved, name) {
                return !ok;
            }
            if self.is_protocol(name)
                && let Some(value_class) = self.protocol_value_class_name_from_type(&arg_resolved)
            {
                return !self.instance_class_satisfies_protocol(
                    &arg_resolved,
                    &value_class,
                    &bound_resolved,
                );
            }
        }
        !assignable::is_assignable(&arg_resolved, &bound_resolved, &self.subst, &self.hierarchy)
    }

    fn type_satisfies_known_protocol_bound(&self, ty: &Type, bound_name: &str) -> Option<bool> {
        match bound_name {
            "Sized" => Some(match self.subst.resolve_type(ty) {
                Type::Str
                | Type::Bytes
                | Type::LiteralString
                | Type::List(_)
                | Type::Set(_)
                | Type::FrozenSet(_)
                | Type::Dict(_, _)
                | Type::Mapping(_, _)
                | Type::Tuple(_)
                | Type::TupleShape(_)
                | Type::TupleVar(_) => true,
                Type::Record { name, .. } => self.lookup_class_method_member(&name, "__len__").is_some(),
                _ => false,
            }),
            _ => None,
        }
    }

    /// Try to infer tensor shape from a file path in an `np.load("...")` call.
    /// Instantiate a type with fresh type vars — for let-generalization.
    /// Creates a copy where each Var(id) is replaced with a fresh Var(new_id),
    /// preserving sharing (same id → same new_id).
    fn instantiate_type(&mut self, ty: &Type) -> Type {
        let free = self.subst.free_type_vars(ty);
        if free.is_empty() {
            return ty.clone();
        }
        let mut mapping: HashMap<TypeVarId, TypeVarId> = HashMap::new();
        for &old_id in &free {
            let new_id = self.fresh.fresh_type_var();
            mapping.insert(old_id, new_id);
            if let Some(def) = self.type_var_defs.get(&old_id).cloned() {
                let mut rebound = def;
                rebound.id = new_id;
                self.type_var_defs.insert(new_id, rebound);
            }
        }
        Self::substitute_vars(ty, &mapping)
    }

    /// Substitute type vars according to a mapping.
    fn substitute_vars(ty: &Type, map: &HashMap<TypeVarId, TypeVarId>) -> Type {
        match ty {
            Type::Var(id) => {
                if let Some(&new_id) = map.get(id) {
                    Type::Var(new_id)
                } else {
                    ty.clone()
                }
            }
            Type::Fun { params, effect, ret } => Type::Fun {
                params: params.iter().map(|p| Self::substitute_vars(p, map)).collect(),
                effect: effect.clone(),
                ret: Box::new(Self::substitute_vars(ret, map)),
            },
            Type::List(inner) => Type::List(Box::new(Self::substitute_vars(inner, map))),
            Type::Dict(k, v) => Type::Dict(
                Box::new(Self::substitute_vars(k, map)),
                Box::new(Self::substitute_vars(v, map)),
            ),
            Type::Tuple(elts) => Type::Tuple(elts.iter().map(|t| Self::substitute_vars(t, map)).collect()),
            Type::TupleShape(shape) => Type::TupleShape(TupleShape {
                prefix: shape.prefix.iter().map(|t| Self::substitute_vars(t, map)).collect(),
                middle: shape.middle.as_ref().map(|middle| match middle {
                    TupleMiddle::Unbounded(inner) => {
                        TupleMiddle::Unbounded(Box::new(Self::substitute_vars(inner, map)))
                    }
                    TupleMiddle::TypeVarTuple(id) => {
                        TupleMiddle::TypeVarTuple(*map.get(id).unwrap_or(id))
                    }
                }),
                suffix: shape.suffix.iter().map(|t| Self::substitute_vars(t, map)).collect(),
            }),
            Type::Optional(inner) => Type::Optional(Box::new(Self::substitute_vars(inner, map))),
            Type::Union(members) => Type::Union(members.iter().map(|m| Self::substitute_vars(m, map)).collect()),
            Type::Record { name, fields } => Type::Record {
                name: name.clone(),
                fields: fields.iter().map(|(n, t)| (n.clone(), Self::substitute_vars(t, map))).collect(),
            },
            _ => ty.clone(),
        }
    }

    /// Check if a type annotation contains `Final` (e.g. `Final[int]`, `Final`)
    fn annot_contains_final(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(n) => n == "Final",
            TypeAnnotKind::Subscript { name, .. } => name == "Final",
            _ => false,
        }
    }

    fn annot_contains_classvar(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(n) => n == "ClassVar",
            TypeAnnotKind::Subscript { name, .. } => name == "ClassVar",
            _ => false,
        }
    }

    fn annot_contains_required_notrequired(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(n) => matches!(n.as_str(), "Required" | "NotRequired"),
            TypeAnnotKind::Subscript { name, args } => {
                matches!(name.as_str(), "Required" | "NotRequired")
                    || args.iter().any(Self::annot_contains_required_notrequired)
            }
            TypeAnnotKind::Union(types) => types.iter().any(Self::annot_contains_required_notrequired),
            TypeAnnotKind::Optional(inner) => Self::annot_contains_required_notrequired(inner),
            TypeAnnotKind::Callable { params, ret, .. } => {
                params.iter().any(Self::annot_contains_required_notrequired)
                    || Self::annot_contains_required_notrequired(ret)
            }
            TypeAnnotKind::TypeList(items) => items.iter().any(Self::annot_contains_required_notrequired),
            TypeAnnotKind::Unpack(inner) => Self::annot_contains_required_notrequired(inner),
            _ => false,
        }
    }

    fn strip_annotated_wrapper<'a>(annot: &'a TypeAnnot) -> &'a TypeAnnot {
        match &annot.kind {
            TypeAnnotKind::Subscript { name, args } if name == "Annotated" && !args.is_empty() => {
                Self::strip_annotated_wrapper(&args[0])
            }
            _ => annot,
        }
    }

    fn annot_has_invalid_required_notrequired_nesting(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Subscript { name, args }
                if matches!(name.as_str(), "Required" | "NotRequired") && !args.is_empty() =>
            {
                let inner = Self::strip_annotated_wrapper(&args[0]);
                matches!(
                    &inner.kind,
                    TypeAnnotKind::Subscript { name, .. }
                        if matches!(name.as_str(), "Required" | "NotRequired")
                )
            }
            _ => false,
        }
    }

    fn annot_contains_unpack(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(n) => n == "Unpack",
            TypeAnnotKind::Unpack(_) => true,
            TypeAnnotKind::Subscript { name, args } => {
                name == "Unpack" || args.iter().any(Self::annot_contains_unpack)
            }
            TypeAnnotKind::Union(types) => types.iter().any(Self::annot_contains_unpack),
            TypeAnnotKind::Optional(inner) => Self::annot_contains_unpack(inner),
            TypeAnnotKind::Callable { params, ret, .. } => {
                params.iter().any(Self::annot_contains_unpack) || Self::annot_contains_unpack(ret)
            }
            TypeAnnotKind::TypeList(items) => items.iter().any(Self::annot_contains_unpack),
            _ => false,
        }
    }

    /// Check if a type annotation references any registered TypeVar/ParamSpec/TypeVarTuple.
    fn annot_contains_typevar(&self, annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(n) => self.type_vars.contains_key(n.as_str()),
            TypeAnnotKind::Subscript { args, .. } => {
                args.iter().any(|a| self.annot_contains_typevar(a))
            }
            TypeAnnotKind::Union(types) => {
                types.iter().any(|t| self.annot_contains_typevar(t))
            }
            TypeAnnotKind::Unpack(inner) => self.annot_contains_typevar(inner),
            TypeAnnotKind::TypeList(items) => items.iter().any(|t| self.annot_contains_typevar(t)),
            _ => false,
        }
    }

    fn annot_contains_type_params_in_current_scope(&self, annot: &TypeAnnot) -> bool {
        let mut allowed = self.current_annotation_allowed_generic_names();
        allowed.extend(self.module_type_var_names.iter().cloned());
        let forbidden = self.current_forbidden_generic_names();
        let mut found = HashSet::new();
        self.collect_typevar_names_in_annot(annot, &allowed, &forbidden, &mut found);
        !found.is_empty()
    }

    fn paramspec_component_name(name: &str) -> Option<(&str, bool)> {
        if let Some(base) = name.strip_suffix(".args") {
            Some((base, true))
        } else if let Some(base) = name.strip_suffix(".kwargs") {
            Some((base, false))
        } else {
            None
        }
    }

    fn paramspec_name_from_annot(&self, annot: &TypeAnnot) -> Option<String> {
        match &annot.kind {
            TypeAnnotKind::Named(name) if self
                .type_vars
                .get(name.as_str())
                .is_some_and(|(_, kind)| matches!(kind, TypeVarKind::ParamSpec)) =>
            {
                Some(name.clone())
            }
            _ => None,
        }
    }

    fn paramspec_component_from_annot(&self, annot: &TypeAnnot) -> Option<(String, bool)> {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                let (base, is_args) = Self::paramspec_component_name(name)?;
                self.type_vars
                    .get(base)
                    .filter(|(_, kind)| matches!(kind, TypeVarKind::ParamSpec))
                    .map(|_| (base.to_string(), is_args))
            }
            _ => None,
        }
    }

    fn find_class_method_stmt<'a>(&self, class: &'a ClassDef, method_name: &str) -> Option<&'a Stmt> {
        class.body.iter().find(|stmt| {
            matches!(&stmt.kind, StmtKind::FunDef(fun) if fun.name == method_name)
                || matches!(&stmt.kind, StmtKind::Decorated { inner, .. }
                    if matches!(&inner.kind, StmtKind::FunDef(fun) if fun.name == method_name))
        })
    }

    fn class_method_fundef<'a>(&self, stmt: &'a Stmt) -> Option<&'a FunDef> {
        match &stmt.kind {
            StmtKind::FunDef(fun) => Some(fun),
            StmtKind::Decorated { inner, .. } => match &inner.kind {
                StmtKind::FunDef(fun) => Some(fun),
                _ => None,
            },
            _ => None,
        }
    }

    /// Check that PEP 695 class[T] does not also use Generic[T] or Protocol[T] base.
    fn check_pep695_generic_conflict(&mut self, class: &ClassDef) {
        if class.type_params.is_empty() { return; }
        for base in &class.bases {
            match &base.kind {
                ExprKind::Index { obj, .. } => {
                    if let ExprKind::Ident(name) = &obj.kind {
                        if name == "Generic" || name == "Protocol" {
                            self.errors.push(TypeError::other(
                                format!("class with type parameter syntax cannot use {}[] as base", name),
                                base.span,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn validate_typevartuple_base_args(&mut self, class: &ClassDef) {
        for base in &class.bases {
            let ExprKind::Index { obj, index } = &base.kind else {
                continue;
            };
            let ExprKind::Ident(base_name) = &obj.kind else {
                continue;
            };
            if base_name != "Generic" && base_name != "Protocol" {
                continue;
            }
            let args: Vec<&Expr> = match &index.kind {
                ExprKind::Tuple(items) => items.iter().collect(),
                _ => vec![index],
            };
            let mut variadic_count = 0usize;
            for arg in args {
                match &arg.kind {
                    ExprKind::Starred(inner) => {
                        if let ExprKind::Ident(name) = &inner.kind {
                            if self
                                .type_vars
                                .get(name.as_str())
                                .is_some_and(|(_, kind)| matches!(kind, TypeVarKind::TypeVarTuple))
                            {
                                variadic_count += 1;
                            }
                        }
                    }
                    ExprKind::Ident(name)
                        if self
                            .type_vars
                            .get(name.as_str())
                            .is_some_and(|(_, kind)| matches!(kind, TypeVarKind::TypeVarTuple)) =>
                    {
                        self.errors.push(TypeError::other(
                            "TypeVarTuple must always be unpacked",
                            arg.span,
                        ));
                        variadic_count += 1;
                    }
                    _ => {}
                }
            }
            if variadic_count > 1 {
                self.errors.push(TypeError::other(
                    "only one TypeVarTuple may appear in a type parameter list",
                    base.span,
                ));
            }
        }
    }

    fn validate_typevartuple_annotation_context(&mut self, annot: &TypeAnnot, unpacked: bool) {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                if !unpacked
                    && self
                        .type_vars
                        .get(name.as_str())
                        .is_some_and(|(_, kind)| matches!(kind, TypeVarKind::TypeVarTuple))
                {
                    self.errors.push(TypeError::other(
                        "TypeVarTuple must always be unpacked",
                        annot.span,
                    ));
                }
            }
            TypeAnnotKind::Unpack(inner) => {
                self.validate_typevartuple_annotation_context(inner, true);
            }
            TypeAnnotKind::Subscript { args, .. } => {
                for arg in args {
                    self.validate_typevartuple_annotation_context(arg, false);
                }
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                for param in params {
                    self.validate_typevartuple_annotation_context(param, false);
                }
                self.validate_typevartuple_annotation_context(ret, false);
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                for item in items {
                    self.validate_typevartuple_annotation_context(item, false);
                }
            }
            TypeAnnotKind::Optional(inner) => {
                self.validate_typevartuple_annotation_context(inner, false);
            }
            _ => {}
        }
    }

    fn validate_paramspec_annotation_context(&mut self, annot: &TypeAnnot, _allow_callable_binders: bool) {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                if self.paramspec_name_from_annot(annot).is_some() {
                    self.errors.push(TypeError::other(
                        "ParamSpec is not valid in this annotation",
                        annot.span,
                    ));
                } else if Self::paramspec_component_name(name).is_some() {
                    self.errors.push(TypeError::other(
                        "ParamSpec components are only valid for *args and **kwargs parameters",
                        annot.span,
                    ));
                }
            }
            TypeAnnotKind::Subscript { name, args }
                if self.is_typing_name(name, "Callable") && args.len() == 2 =>
            {
                match &args[0].kind {
                    TypeAnnotKind::TypeList(items) => {
                        for item in items {
                            self.validate_paramspec_annotation_context(item, false);
                        }
                    }
                    TypeAnnotKind::Ellipsis => {}
                    _ => self.validate_callable_paramspec_binder(&args[0]),
                }
                self.validate_paramspec_annotation_context(&args[1], false);
            }
            TypeAnnotKind::Callable { params, ret, syntax } => {
                if matches!(syntax, CallableSyntax::ParamSpec) {
                    if let Some(param) = params.first() {
                        self.validate_callable_paramspec_binder(param);
                    }
                } else {
                    for param in params {
                        self.validate_paramspec_annotation_context(param, true);
                    }
                }
                self.validate_paramspec_annotation_context(ret, false);
            }
            TypeAnnotKind::Subscript { name, args } => {
                if self.is_typing_name(name, "Concatenate") && args.iter().any(|arg| self.annot_contains_typevar(arg)) {
                    self.errors.push(TypeError::other(
                        "Concatenate is only valid as the parameter expression of Callable",
                        annot.span,
                    ));
                    return;
                }
                if let Some(class_info) = self.class_infos.get(name).cloned() {
                    self.validate_paramspec_specialization(&class_info, args, annot.span);
                    return;
                }
                if let Some(alias_ty) = self.type_alias_types.get(name).cloned() {
                    let raw_paramspec_specialization = args.len() == 1 && (
                        self.paramspec_name_from_annot(&args[0]).is_some()
                            || matches!(args[0].kind, TypeAnnotKind::Ellipsis | TypeAnnotKind::Unknown)
                            || matches!(&args[0].kind, TypeAnnotKind::Subscript { name, .. } if self.is_typing_name(name, "Concatenate"))
                    );
                    if self.type_contains_paramspec_var(&alias_ty) || raw_paramspec_specialization {
                        self.validate_paramspec_alias_specialization(args, annot.span);
                        return;
                    }
                }
                for arg in args {
                    self.validate_paramspec_annotation_context(arg, false);
                }
            }
            TypeAnnotKind::Union(items) => {
                for item in items {
                    self.validate_paramspec_annotation_context(item, false);
                }
            }
            TypeAnnotKind::Optional(inner) => {
                self.validate_paramspec_annotation_context(inner, false);
            }
            _ => {}
        }
    }

    fn validate_callable_paramspec_binder(&mut self, annot: &TypeAnnot) {
        match &annot.kind {
            TypeAnnotKind::Callable { .. } => {
                self.validate_paramspec_annotation_context(annot, false);
                return;
            }
            TypeAnnotKind::Subscript { name, .. } if self.is_typing_name(name, "Callable") => {
                self.validate_paramspec_annotation_context(annot, false);
                return;
            }
            TypeAnnotKind::Named(name)
                if self.paramspec_name_from_annot(annot).is_some()
                    || Self::callable_paramspec_bare_name_allowed(name) =>
            {
                return;
            }
            _ => {}
        }
        let TypeAnnotKind::Subscript { name, args } = &annot.kind else {
            self.errors.push(TypeError::other(
                "Callable parameter expression must be a ParamSpec, Concatenate[..., P], or ...",
                annot.span,
            ));
            return;
        };
        if !self.is_typing_name(name, "Concatenate") || args.is_empty() {
            self.errors.push(TypeError::other(
                "Callable parameter expression must be a ParamSpec or Concatenate[..., P]",
                annot.span,
            ));
            return;
        }
        for arg in &args[..args.len().saturating_sub(1)] {
            self.validate_paramspec_annotation_context(arg, false);
        }
        let tail = args.last().unwrap();
        let tail_is_ellipsis = matches!(tail.kind, TypeAnnotKind::Ellipsis);
        if self.paramspec_name_from_annot(tail).is_none() && !tail_is_ellipsis {
            self.errors.push(TypeError::other(
                "Concatenate must end with a ParamSpec or ...",
                annot.span,
            ));
        }
    }

    fn callable_paramspec_bare_name_allowed(name: &str) -> bool {
        !matches!(
            name,
            "int"
                | "float"
                | "complex"
                | "bool"
                | "str"
                | "bytes"
                | "Any"
                | "Never"
                | "NoReturn"
                | "None"
                | "NoneType"
                | "object"
                | "type"
                | "Type"
                | "TypeForm"
                | "list"
                | "dict"
                | "tuple"
                | "set"
                | "frozenset"
                | "Mapping"
                | "MutableMapping"
                | "Optional"
                | "Union"
                | "Callable"
                | "Concatenate"
                | "Unpack"
        )
    }

    fn validate_paramspec_specialization(&mut self, class_info: &ClassInfo, args: &[TypeAnnot], span: Span) {
        let param_kinds: Vec<TypeVarKind> = class_info.type_params.iter().map(|tp| tp.kind).collect();
        let Some(paramspec_index) = param_kinds.iter().position(|kind| matches!(kind, TypeVarKind::ParamSpec)) else {
            return;
        };
        if param_kinds.iter().filter(|kind| matches!(kind, TypeVarKind::ParamSpec)).count() != 1 {
            return;
        }
        let fixed_prefix = param_kinds[..paramspec_index]
            .iter()
            .filter(|kind| matches!(kind, TypeVarKind::TypeVar))
            .count();
        if args.len() <= fixed_prefix {
            return;
        }
        let remaining = &args[fixed_prefix..];
        if remaining.len() == 1 {
            match &remaining[0].kind {
                TypeAnnotKind::Ellipsis => return,
                TypeAnnotKind::Unknown => return,
                TypeAnnotKind::TypeList(_) => return,
                TypeAnnotKind::Named(_) if self.paramspec_name_from_annot(&remaining[0]).is_some() => return,
                TypeAnnotKind::Subscript { name, .. } if name == "Concatenate" => {
                    self.validate_callable_paramspec_binder(&remaining[0]);
                    return;
                }
                _ => {}
            }
        } else if !remaining.is_empty() {
            return;
        }
        self.errors.push(TypeError::other(
            format!("type parameter '{}' expects a ParamSpec specialization", class_info.type_params[paramspec_index].name),
            span,
        ));
    }

    fn validate_paramspec_alias_specialization(&mut self, args: &[TypeAnnot], span: Span) {
        if args.len() != 1 {
            self.errors.push(TypeError::other(
                "type alias expects a ParamSpec specialization",
                span,
            ));
            return;
        }
        let arg = &args[0];
        if self.paramspec_name_from_annot(arg).is_some()
            || matches!(arg.kind, TypeAnnotKind::Ellipsis | TypeAnnotKind::Unknown | TypeAnnotKind::TypeList(_))
        {
            return;
        }
        if matches!(&arg.kind, TypeAnnotKind::Subscript { name, .. } if name == "Concatenate") {
            self.validate_callable_paramspec_binder(arg);
            return;
        }
        self.errors.push(TypeError::other(
            "type alias expects a ParamSpec specialization",
            span,
        ));
    }

    fn type_contains_paramspec_var(&self, ty: &Type) -> bool {
        match ty {
            Type::Var(id) => self
                .type_var_defs
                .get(id)
                .is_some_and(|def| matches!(def.kind, TypeVarKind::ParamSpec)),
            Type::Fun { params, ret, .. } => {
                params.iter().any(|param| self.type_contains_paramspec_var(param))
                    || self.type_contains_paramspec_var(ret)
            }
            Type::List(inner)
            | Type::TupleVar(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TypeType(inner) => self.type_contains_paramspec_var(inner),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                self.type_contains_paramspec_var(key) || self.type_contains_paramspec_var(value)
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().any(|item| self.type_contains_paramspec_var(item))
            }
            Type::Record { fields, .. } => fields
                .iter()
                .any(|(_, field_ty)| self.type_contains_paramspec_var(field_ty)),
            Type::ValueObject { base, .. } => self.type_contains_paramspec_var(base),
            _ => false,
        }
    }

    fn is_primitive(ty: &Type) -> bool {
        matches!(ty, Type::Int | Type::Float | Type::Complex | Type::Bool | Type::Str | Type::None | Type::Bytes)
    }

    /// Returns `Some(Type::Tensor(...))` if the file exists and has a readable header.
    pub fn try_infer_load_shape(&self, path: &str) -> Option<Type> {
        let info = crate::file_inspect::inspect_file(path)?;
        let dims: Vec<NatType> = info.shape.iter().map(|&d| NatType::Lit(d)).collect();
        Some(Type::Tensor(dims))
    }

}
