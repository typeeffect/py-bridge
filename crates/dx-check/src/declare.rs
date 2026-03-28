//! Declaration pass — collects all top-level declarations before type checking.
//!
//! This is Phase 1 of a two-pass type checking strategy. It walks the AST once
//! to extract class definitions, function signatures, type aliases, TypeVar
//! registrations, and import bindings. After this pass, ALL names are known,
//! enabling forward references in Phase 2 (full type inference).

use std::collections::{HashMap, HashSet};

use dx_ir::types::*;
use dx_ir::uir::{
    self, Module, Stmt, StmtKind, Expr, ExprKind, ClassDef, FunDef, BinOp,
    TypeAnnot, TypeAnnotKind, Pattern, NatOp,
};

fn convert_param_kind(kind: uir::ParamKind) -> ParamKind {
    match kind {
        uir::ParamKind::Positional => ParamKind::Positional,
        uir::ParamKind::PositionalOnly => ParamKind::PositionalOnly,
        uir::ParamKind::KeywordOnly => ParamKind::KeywordOnly,
        uir::ParamKind::Args => ParamKind::Args,
        uir::ParamKind::Kwargs => ParamKind::Kwargs,
    }
}

/// All declarations collected from a module in a single pass.
#[derive(Debug, Default)]
pub struct Declarations {
    /// All class definitions: name -> ClassInfo
    pub classes: HashMap<String, ClassInfo>,
    /// Synthetic nominal type definitions collected outside `class` syntax
    /// (for example `NewType` declarations).
    pub type_defs: HashMap<String, crate::env::TypeDef>,
    /// All function signatures: name -> Type (Fun type)
    pub functions: HashMap<String, Type>,
    /// TypeVar registrations: name -> TypeVarDef
    pub type_vars: HashMap<String, TypeVarDef>,
    /// Type aliases: names defined via `X: TypeAlias = ...` or `type X = ...`
    pub type_aliases: HashSet<String>,
    /// Alias objects that are not runtime-instantiable, such as `type X = ...` and `TypeAliasType(...)`.
    pub type_alias_defs: HashSet<String>,
    /// Resolved bodies for type aliases that the checker can model directly.
    pub type_alias_types: HashMap<String, Type>,
    /// Type parameters declared by aliases, including plain TypeAlias and `type`.
    pub alias_type_params: HashMap<String, Vec<TypeVarDef>>,
    /// Overload signatures: name -> Vec<Type>
    pub overloads: HashMap<String, Vec<Type>>,
    /// Overload signature metadata aligned with `overloads`
    pub overload_meta: HashMap<String, Vec<OverloadSigMeta>>,
    /// Non-overload function signature metadata
    pub function_meta: HashMap<String, OverloadSigMeta>,
    /// Qualified method signature metadata: `Class.method` -> sig meta
    pub method_meta: HashMap<String, OverloadSigMeta>,
    /// Class hierarchy: (child, parents)
    pub hierarchy: Vec<(String, Vec<String>)>,
    /// Import bindings: name -> Type (usually Unknown)
    pub imports: HashMap<String, Type>,
    /// Runtime visibility for imported names in annotation contexts.
    /// The bool indicates whether the imported runtime value is a legal type expression.
    pub annotation_runtime_imports: HashMap<String, (bool, dx_ir::Span)>,
    /// Names of TypeAlias aliases (e.g., `from typing import TypeAlias as TA`)
    pub type_alias_names: HashSet<String>,
    /// Names that alias `ClassVar` (e.g. `from typing import ClassVar as CV`)
    pub classvar_names: HashSet<String>,
    /// Specialized (non-generic) aliases
    pub specialized_aliases: HashSet<String>,
    /// Generic param counts: class_name -> count
    pub generic_param_count: HashMap<String, usize>,
    /// @final classes
    pub final_classes: HashSet<String>,
    /// @final methods per class
    pub final_methods: HashMap<String, Vec<String>>,
    /// Final fields per class
    pub final_fields: HashMap<String, Vec<String>>,
    /// Class methods: class_name -> method names
    pub class_methods: HashMap<String, Vec<String>>,
    /// function name -> TypedDict name for `**kwargs: Unpack[TD]`
    pub kwargs_unpack_typedicts: HashMap<String, String>,
    /// qualified method name -> TypedDict name for `**kwargs: Unpack[TD]`
    pub method_kwargs_unpack_typedicts: HashMap<String, String>,
    /// Names decorated with `@dataclass_transform`
    pub dataclass_transforms: HashMap<String, DataclassTransformInfo>,
}

#[derive(Debug, Clone, Default)]
pub struct OverloadSigMeta {
    pub min_arity: usize,
    pub max_arity: Option<usize>,
    pub has_varargs: bool,
    pub has_varkwargs: bool,
    pub varargs_index: Option<usize>,
    pub params: Vec<OverloadParamMeta>,
    pub generator_sig: Option<GeneratorSigMeta>,
    pub is_deprecated: bool,
}

#[derive(Debug, Clone)]
pub struct OverloadParamMeta {
    pub name: Option<String>,
    pub kind: uir::ParamKind,
    pub has_default: bool,
    pub annotation_unpack: bool,
    pub paramspec_component: Option<bool>,
    pub literal_bool: Option<bool>,
    pub default_bool: Option<bool>,
}

#[derive(Debug, Clone)]
pub enum GeneratorSigMeta {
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

/// Internal counter for generating fresh TypeVarIds during declaration pass.
struct DeclFresh {
    next_id: u32,
}

impl DeclFresh {
    fn new() -> Self {
        // Start at a high offset to avoid collisions with the main checker's FreshVars.
        // The checker re-registers TypeVars with its own IDs during apply_declarations.
        Self { next_id: 100_000 }
    }

    fn fresh_type_var(&mut self) -> TypeVarId {
        let id = TypeVarId(self.next_id);
        self.next_id += 1;
        id
    }

    fn fresh_effect_var(&mut self) -> EffectVarId {
        let id = EffectVarId(self.next_id);
        self.next_id += 1;
        id
    }
}

/// Collect all declarations from a module without performing type inference.
pub fn collect_declarations(module: &Module) -> Declarations {
    let mut decls = Declarations::default();
    decls.type_alias_names.insert("TypeAlias".to_string());
    decls.classvar_names.insert("ClassVar".to_string());
    let mut fresh = DeclFresh::new();
    for stmt in &module.stmts {
        collect_stmt(&mut decls, &mut fresh, stmt, &[]);
    }
    decls
}

/// Process a single statement, collecting declarations.
/// `decorators` carries any decorators from a wrapping Decorated node.
fn collect_stmt(
    decls: &mut Declarations,
    fresh: &mut DeclFresh,
    stmt: &Stmt,
    decorators: &[Expr],
) {
    match &stmt.kind {
        StmtKind::FunDef(fun) => {
            collect_fundef(decls, fresh, fun, decorators);
        }

        StmtKind::ClassDef(class) => {
            collect_classdef(decls, fresh, class, decorators);
        }

        StmtKind::Decorated { decorators: decors, inner } => {
            collect_stmt(decls, fresh, inner, decors);
        }

        StmtKind::Assign { target, type_annot, value } => {
            collect_assign(decls, fresh, target, type_annot.as_ref(), value, stmt);
        }

        StmtKind::Import(import) => {
            collect_import(decls, import);
        }

        StmtKind::If { branches, else_body: _ } => {
            for (cond, body) in branches {
                if expr_spells_type_checking_guard(cond) {
                    for stmt in body {
                        collect_stmt(decls, fresh, stmt, &[]);
                    }
                }
            }
        }

        // Other statement kinds are not declarations — skip.
        _ => {}
    }
}

fn expr_spells_type_checking_guard(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Ident(name) => name == "TYPE_CHECKING",
        ExprKind::Member { obj, field } => {
            field == "TYPE_CHECKING" && matches!(&obj.kind, ExprKind::Ident(_))
        }
        _ => false,
    }
}

// ── Function declarations ──

fn collect_fundef(
    decls: &mut Declarations,
    fresh: &mut DeclFresh,
    fun: &FunDef,
    decorators: &[Expr],
) {
    if let Some(info) = parse_dataclass_transform_info(decorators) {
        decls.dataclass_transforms.insert(fun.name.clone(), info);
    }

    let is_overload = decorators.iter().any(|d| {
        matches!(&d.kind, ExprKind::Ident(n) if n == "overload")
    });

    // Build the function type from annotations only (no inference).
    let param_types: Vec<Type> = fun.params.iter().map(|p| {
        if let Some(annot) = &p.type_annot {
            resolve_annot(annot, &decls.type_vars)
        } else {
            Type::Unknown
        }
    }).collect();

    let ret_ty = if let Some(rt) = &fun.return_type {
        resolve_annot(rt, &decls.type_vars)
    } else {
        Type::Unknown
    };

    let effect = EffectRow::Var(fresh.fresh_effect_var());
    let fun_type = Type::Fun {
        params: param_types,
        effect,
        ret: Box::new(ret_ty),
    };
    let is_deprecated = decorators_contain_deprecated(decorators);

    if is_overload {
        decls.overloads.entry(fun.name.clone())
            .or_default()
            .push(fun_type);
        let mut meta = build_overload_meta(fun, &decls.type_vars);
        meta.is_deprecated = is_deprecated;
        decls.overload_meta.entry(fun.name.clone())
            .or_default()
            .push(meta);
    } else {
        decls.functions.insert(fun.name.clone(), fun_type);
        let mut meta = build_overload_meta(fun, &decls.type_vars);
        meta.is_deprecated = is_deprecated;
        decls.function_meta.insert(fun.name.clone(), meta);
    }

    if let Some(td_name) = extract_kwargs_unpack_typedict(fun) {
        decls.kwargs_unpack_typedicts.insert(fun.name.clone(), td_name);
    }
}

fn decorators_contain_deprecated(decorators: &[Expr]) -> bool {
    decorators.iter().any(|d| match &d.kind {
        ExprKind::Ident(name) => name == "deprecated",
        ExprKind::Call { func, .. } => matches!(&func.kind, ExprKind::Ident(name) if name == "deprecated"),
        ExprKind::Member { field, .. } => field == "deprecated",
        _ => false,
    })
}

fn parse_dataclass_transform_info(decorators: &[Expr]) -> Option<DataclassTransformInfo> {
    decorators.iter().find_map(|decorator| {
        let ExprKind::Call { func, kwargs, .. } = &decorator.kind else {
            return None;
        };
        let is_transform = matches!(&func.kind, ExprKind::Ident(name) if name == "dataclass_transform")
            || matches!(&func.kind, ExprKind::Member { field, .. } if field == "dataclass_transform");
        if !is_transform {
            return None;
        }
        let mut info = DataclassTransformInfo::default();
        for (name, value) in kwargs {
            match name.as_str() {
                "kw_only_default" => {
                    if let ExprKind::Bool(v) = value.kind {
                        info.kw_only_default = v;
                    }
                }
                "order_default" => {
                    if let ExprKind::Bool(v) = value.kind {
                        info.order_default = v;
                    }
                }
                "frozen_default" => {
                    if let ExprKind::Bool(v) = value.kind {
                        info.frozen_default = v;
                    }
                }
                "field_specifiers" => match &value.kind {
                    ExprKind::Tuple(items) | ExprKind::List(items) => {
                        for item in items {
                            if let ExprKind::Ident(name) = &item.kind {
                                info.field_specifiers.push(name.clone());
                            }
                        }
                    }
                    ExprKind::Ident(name) => info.field_specifiers.push(name.clone()),
                    _ => {}
                },
                _ => {}
            }
        }
        Some(info)
    })
}

fn decorator_transform_provider<'a>(
    decorators: &'a [Expr],
    decls: &'a Declarations,
) -> Option<&'a DataclassTransformInfo> {
    decorators.iter().find_map(|decorator| match &decorator.kind {
        ExprKind::Ident(name) => decls.dataclass_transforms.get(name),
        ExprKind::Member { field, .. } => decls.dataclass_transforms.get(field),
        ExprKind::Call { func, .. } => match &func.kind {
            ExprKind::Ident(name) => decls.dataclass_transforms.get(name),
            ExprKind::Member { field, .. } => decls.dataclass_transforms.get(field),
            _ => None,
        },
        _ => None,
    })
}

fn effective_dataclass_transform_info(
    class: &ClassDef,
    decorators: &[Expr],
    decls: &Declarations,
    base_names: &[String],
    _metaclass_name: Option<&str>,
) -> Option<DataclassTransformInfo> {
    if let Some(info) = decorator_transform_provider(decorators, decls) {
        return Some(DataclassTransformInfo {
            kw_only_default: decorator_bool_kwarg(decorators, "kw_only")
                .unwrap_or(info.kw_only_default),
            order_default: decorator_bool_kwarg(decorators, "order")
                .unwrap_or(info.order_default),
            frozen_default: decorator_bool_kwarg(decorators, "frozen")
                .unwrap_or(info.frozen_default),
            field_specifiers: info.field_specifiers.clone(),
        });
    }
    for base in base_names {
        if let Some(info) = decls.dataclass_transforms.get(base) {
            return Some(DataclassTransformInfo {
                kw_only_default: extract_bool_class_kwarg(&class.bases, "kw_only")
                    .unwrap_or(info.kw_only_default),
                order_default: extract_bool_class_kwarg(&class.bases, "order")
                    .unwrap_or(info.order_default),
                frozen_default: extract_bool_class_kwarg(&class.bases, "frozen")
                    .unwrap_or(info.frozen_default),
                field_specifiers: info.field_specifiers.clone(),
            });
        }
    }
    None
}

fn propagated_dataclass_transform_info(
    decorators: &[Expr],
    decls: &Declarations,
    base_names: &[String],
    metaclass_name: Option<&str>,
) -> Option<DataclassTransformInfo> {
    if let Some(meta_name) = metaclass_name
        && let Some(info) = decls.dataclass_transforms.get(meta_name)
    {
        return Some(info.clone());
    }
    if let Some(info) = decorator_transform_provider(decorators, decls) {
        return Some(info.clone());
    }
    for base in base_names {
        if let Some(info) = decls.dataclass_transforms.get(base) {
            return Some(info.clone());
        }
    }
    None
}

fn decorator_bool_kwarg(decorators: &[Expr], name: &str) -> Option<bool> {
    decorators.iter().find_map(|decorator| match &decorator.kind {
        ExprKind::Call { kwargs, .. } => kwargs.iter().find_map(|(kw, value)| {
            if kw == name {
                match value.kind {
                    ExprKind::Bool(v) => Some(v),
                    _ => None,
                }
            } else {
                None
            }
        }),
        _ => None,
    })
}

fn extract_kwargs_unpack_typedict(fun: &FunDef) -> Option<String> {
    let kwargs_param = fun.params.iter().find(|param| matches!(param.kind, uir::ParamKind::Kwargs))?;
    let annot = kwargs_param.type_annot.as_ref()?;
    match &annot.kind {
        TypeAnnotKind::Unpack(inner) => {
            let TypeAnnotKind::Named(td_name) = &inner.kind else {
                return None;
            };
            Some(td_name.clone())
        }
        TypeAnnotKind::Subscript { name, args } => {
            if name != "Unpack" || args.len() != 1 {
                return None;
            }
            let TypeAnnotKind::Named(td_name) = &args[0].kind else {
                return None;
            };
            Some(td_name.clone())
        }
        _ => None,
    }
}

// ── Class declarations ──

fn collect_classdef(
    decls: &mut Declarations,
    fresh: &mut DeclFresh,
    class: &ClassDef,
    decorators: &[Expr],
) {
    fn pep695_type_params_from_annots(
        annots: &[TypeAnnot],
        fresh: &mut DeclFresh,
        type_vars: &HashMap<String, TypeVarDef>,
    ) -> Vec<TypeVarDef> {
        annots
            .iter()
            .filter_map(|annot| match &annot.kind {
                TypeAnnotKind::Named(raw_name) => Some((raw_name.as_str(), None, Vec::new())),
                TypeAnnotKind::Subscript { name, args } if name == "__TypeParam" && args.len() == 2 => {
                    let TypeAnnotKind::Named(raw_name) = &args[0].kind else {
                        return None;
                    };
                    match &args[1].kind {
                        TypeAnnotKind::TypeList(items) => {
                            let constraints = items
                                .iter()
                                .map(|item| resolve_annot(item, type_vars))
                                .collect();
                            Some((raw_name.as_str(), None, constraints))
                        }
                        _ => Some((raw_name.as_str(), Some(Box::new(resolve_annot(&args[1], type_vars))), Vec::new())),
                    }
                }
                _ => None,
            })
            .map(|(raw_name, upper_bound, constraints)| {
                let (kind, name) = if let Some(rest) = raw_name.strip_prefix("**") {
                    (TypeVarKind::ParamSpec, rest.to_string())
                } else if let Some(rest) = raw_name.strip_prefix('*') {
                    (TypeVarKind::TypeVarTuple, rest.to_string())
                } else {
                    (TypeVarKind::TypeVar, raw_name.to_string())
                };
                TypeVarDef {
                    id: fresh.fresh_type_var(),
                    name,
                    kind,
                    upper_bound,
                    constraints,
                    variance: Variance::Inferred,
                    default: None,
                }
            })
            .collect()
    }

    let is_final = decorators.iter().any(|d| {
        matches!(&d.kind, ExprKind::Ident(n) if n == "final")
            || matches!(&d.kind, ExprKind::Member { obj, field }
                if field == "final" && matches!(&obj.kind, ExprKind::Ident(m) if m == "typing"))
    });
    let explicit_dataclass = decorators.iter().any(|d| {
        match &d.kind {
            ExprKind::Ident(n) => n == "dataclass",
            ExprKind::Call { func, .. } => matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass"),
            _ => false,
        }
    });
    let explicit_dataclass_init = decorators.iter().find_map(|d| {
        match &d.kind {
            ExprKind::Ident(n) if n == "dataclass" => Some(true),
            ExprKind::Call { func, kwargs, .. } if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass") => {
                Some(!kwargs.iter().any(|(name, value)| {
                    name == "init" && matches!(value.kind, ExprKind::Bool(false))
                }))
            }
            _ => None,
        }
    }).unwrap_or(false);
    let explicit_dataclass_match_args = decorators.iter().find_map(|d| {
        match &d.kind {
            ExprKind::Ident(n) if n == "dataclass" => Some(true),
            ExprKind::Call { func, kwargs, .. } if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass") => {
                Some(!kwargs.iter().any(|(name, value)| {
                    name == "match_args" && matches!(value.kind, ExprKind::Bool(false))
                }))
            }
            _ => None,
        }
    }).unwrap_or(false);
    let explicit_dataclass_eq = decorators.iter().find_map(|d| {
        match &d.kind {
            ExprKind::Ident(n) if n == "dataclass" => Some(true),
            ExprKind::Call { func, kwargs, .. } if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass") => {
                Some(!kwargs.iter().any(|(name, value)| {
                    name == "eq" && matches!(value.kind, ExprKind::Bool(false))
                }))
            }
            _ => None,
        }
    }).unwrap_or(false);
    let explicit_dataclass_order = decorators.iter().find_map(|d| {
        match &d.kind {
            ExprKind::Ident(n) if n == "dataclass" => Some(false),
            ExprKind::Call { func, kwargs, .. } if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass") => {
                Some(kwargs.iter().any(|(name, value)| {
                    name == "order" && matches!(value.kind, ExprKind::Bool(true))
                }))
            }
            _ => None,
        }
    }).unwrap_or(false);
    let explicit_dataclass_unsafe_hash = decorators.iter().any(|d| {
        matches!(&d.kind,
            ExprKind::Call { func, kwargs, .. }
            if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass")
                && kwargs.iter().any(|(name, value)| name == "unsafe_hash" && matches!(value.kind, ExprKind::Bool(true)))
        )
    });
    let explicit_dataclass_frozen = decorators.iter().any(|d| {
        matches!(&d.kind,
            ExprKind::Call { func, kwargs, .. }
            if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass")
                && kwargs.iter().any(|(name, value)| name == "frozen" && matches!(value.kind, ExprKind::Bool(true)))
        )
    });
    let explicit_dataclass_kw_only = decorators.iter().any(|d| {
        matches!(&d.kind,
            ExprKind::Call { func, kwargs, .. }
            if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass")
                && kwargs.iter().any(|(name, value)| name == "kw_only" && matches!(value.kind, ExprKind::Bool(true)))
        )
    });
    let explicit_dataclass_slots = decorators.iter().any(|d| {
        matches!(&d.kind,
            ExprKind::Call { func, kwargs, .. }
            if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass")
                && kwargs.iter().any(|(name, value)| name == "slots" && matches!(value.kind, ExprKind::Bool(true)))
        )
    });

    if is_final {
        decls.final_classes.insert(class.name.clone());
    }

    // Extract base class names
    let (base_names, metaclass_name) = extract_class_bases_and_metaclass(&class.bases);
    let dataclass_transform = effective_dataclass_transform_info(class, decorators, decls, &base_names, metaclass_name.as_deref());
    let propagated_dataclass_transform = propagated_dataclass_transform_info(
        decorators,
        decls,
        &base_names,
        metaclass_name.as_deref(),
    );
    let dataclass_transform_generated = dataclass_transform.is_some() && !explicit_dataclass;
    let dataclass_field_specifiers = dataclass_transform
        .as_ref()
        .map(|info| info.field_specifiers.clone())
        .unwrap_or_default();
    let dataclass_init = if explicit_dataclass {
        explicit_dataclass_init
    } else {
        dataclass_transform.is_some()
    };
    let dataclass_match_args = if explicit_dataclass {
        explicit_dataclass_match_args
    } else {
        true
    };
    let dataclass_eq = if explicit_dataclass {
        explicit_dataclass_eq
    } else {
        dataclass_transform.is_some()
    };
    let dataclass_order = if explicit_dataclass {
        explicit_dataclass_order
    } else {
        dataclass_transform.as_ref().is_some_and(|info| info.order_default)
    };
    let dataclass_unsafe_hash = if explicit_dataclass {
        explicit_dataclass_unsafe_hash
    } else {
        false
    };
    let dataclass_frozen = if explicit_dataclass {
        explicit_dataclass_frozen
    } else {
        extract_bool_class_kwarg(&class.bases, "frozen")
            .or(dataclass_transform.as_ref().map(|info| info.frozen_default))
            .unwrap_or(false)
    };
    let dataclass_kw_only = if explicit_dataclass {
        explicit_dataclass_kw_only
    } else {
        extract_bool_class_kwarg(&class.bases, "kw_only")
            .or(dataclass_transform.as_ref().map(|info| info.kw_only_default))
            .unwrap_or(false)
    };
    let dataclass_slots = explicit_dataclass_slots;
    let is_dataclass = explicit_dataclass || dataclass_transform.is_some();
    let typeddict_total = extract_typeddict_total(&class.bases).unwrap_or(true);
    let typeddict_closed = extract_typeddict_closed(&class.bases);
    let typeddict_extra_items = extract_typeddict_extra_items(&class.bases, &decls.type_vars);
    let typeddict_extra_items_readonly = extract_typeddict_extra_items_readonly(&class.bases);

    decls.hierarchy.push((class.name.clone(), base_names.clone()));

    let is_protocol = base_names.iter().any(|b| b == "Protocol");
    let is_runtime_checkable = decorators.iter().any(|d| {
        match &d.kind {
            ExprKind::Ident(n) => n == "runtime_checkable",
            ExprKind::Member { obj, field } => {
                field == "runtime_checkable"
                    && matches!(&obj.kind, ExprKind::Ident(m) if m == "typing")
            }
            _ => false,
        }
    });
    let is_abstract = base_names.iter().any(|b| b == "ABC" || b == "ABCMeta");
    let is_typeddict = base_names.iter().any(|b| b == "TypedDict")
        || base_names.iter().any(|b| decls.classes.get(b).is_some_and(|info| info.is_typeddict));
    let is_enum = base_names.iter().any(|b| {
        matches!(b.as_str(), "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag")
    }) || base_names.iter().any(|b| decls.classes.get(b).is_some_and(|info| info.is_enum));
    let is_namedtuple = base_names.iter().any(|b| b == "NamedTuple");

    // Collect type params
    let mut type_params: Vec<TypeVarDef> = if class.type_param_annots.is_empty() {
        class.type_params.iter().map(|tp| {
            let (clean_name, kind) = if tp.starts_with("**") {
                (tp[2..].to_string(), TypeVarKind::ParamSpec)
            } else if tp.starts_with('*') {
                (tp[1..].to_string(), TypeVarKind::TypeVarTuple)
            } else {
                (tp.clone(), TypeVarKind::TypeVar)
            };
            let id = fresh.fresh_type_var();
            TypeVarDef {
                id,
                name: clean_name,
                kind,
                upper_bound: None,
                constraints: vec![],
                variance: Variance::Inferred,
                default: None,
            }
        }).collect()
    } else {
        pep695_type_params_from_annots(&class.type_param_annots, fresh, &decls.type_vars)
    };
    if type_params.is_empty() {
        type_params.extend(type_params_from_generic_bases(&class.bases, &decls.type_vars, fresh));
    }

    let mut class_type_vars = decls.type_vars.clone();
    for tp in &type_params {
        class_type_vars.insert(tp.name.clone(), tp.clone());
    }

    // Extract fields from body (Assign statements with annotations)
    let mut fields = HashMap::new();
    let mut field_order = Vec::new();
    let mut final_field_names = Vec::new();
    let mut current_kw_only = dataclass_kw_only;
    let mut enum_value_types: Vec<Type> = Vec::new();
    let mut next_enum_auto_value: i64 = 1;
    let mut enum_ignored_names: HashSet<String> = HashSet::new();
    for stmt in &class.body {
        if let StmtKind::Assign { target, type_annot, value } = &stmt.kind {
            if let Pattern::Name(name, _) = target {
                if is_enum && name == "_ignore_" {
                    if let Some(ignored) = parse_enum_ignore_names(value) {
                        enum_ignored_names.extend(ignored);
                    }
                    continue;
                }
                if is_enum && enum_ignored_names.contains(name) {
                    continue;
                }
                if is_dataclass && type_annot.is_none() {
                    continue;
                }
                if is_namedtuple && type_annot.is_none() {
                    continue;
                }
                if is_dataclass && type_annot.as_ref().is_some_and(annot_is_kw_only_marker) {
                    current_kw_only = true;
                    continue;
                }
                let contains_self_type = type_annot.as_ref().is_some_and(annot_contains_self);
                let ty = if let Some(annot) = type_annot {
                    if contains_self_type {
                        resolve_constructor_annot(annot, &class.name, &class_type_vars)
                    } else {
                        resolve_annot(annot, &class_type_vars)
                    }
                } else {
                    infer_decl_expr_type(value, &decls.type_vars)
                };
                let is_annot_only = matches!(value.kind, ExprKind::None) && value.span == stmt.span;
                let is_field_final = type_annot.as_ref()
                    .map_or(false, |a| annot_contains_final(a));
                let is_classvar = type_annot.as_ref()
                    .map_or(false, |a| annot_contains_classvar(a, &decls.classvar_names));
                let is_required = if is_typeddict {
                    type_annot.as_ref().map_or(typeddict_total, |annot| typed_dict_field_required(annot, typeddict_total))
                } else {
                    true
                };
                let is_readonly = is_typeddict && type_annot.as_ref()
                    .is_some_and(annot_contains_readonly);
                let is_initvar = type_annot.as_ref()
                    .map_or(false, |a| annot_contains_initvar(a));
                let is_kw_only = field_kw_only_override(value, &dataclass_field_specifiers, decls)
                    .unwrap_or(current_kw_only);
                let has_default = if is_typeddict {
                    !is_required
                } else {
                    !is_annot_only && field_has_default_value(value, &dataclass_field_specifiers, decls)
                };
                let assignment_ty = field_assignment_type(value, &dataclass_field_specifiers, decls);
                let include_in_init = !is_classvar
                    && !field_is_excluded_from_init(value, &dataclass_field_specifiers, decls);
                let init_alias = field_init_alias(value, &dataclass_field_specifiers);
                if is_field_final {
                    final_field_names.push(name.clone());
                }
                let explicit_member_value = enum_member_wrapper_value(value, "member");
                let is_explicit_nonmember = enum_member_wrapper_value(value, "nonmember").is_some();
                let is_enum_member = is_enum
                    && type_annot.is_none()
                    && (explicit_member_value.is_some()
                        || (!is_explicit_nonmember
                            && !name.starts_with('_')
                            && name.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')));
                let ty = if is_enum_member {
                    let enum_value_expr = explicit_member_value.unwrap_or(value);
                    let value_ty = enum_member_value_type(enum_value_expr, &decls.type_vars, &mut next_enum_auto_value);
                    enum_value_types.push(value_ty.clone());
                    Type::Record {
                        name: class.name.clone(),
                        fields: vec![
                            ("_value_".to_string(), value_ty.clone()),
                            ("value".to_string(), value_ty),
                        ],
                    }
                } else {
                    ty
                };
                field_order.push(name.clone());
                fields.insert(name.clone(), MemberInfo {
                    ty,
                    assignment_ty,
                    declared_type_name: type_annot.as_ref().and_then(annot_outer_type_name),
                    contains_self_type,
                    contains_self_return_type: false,
                    is_deprecated: false,
                    setter_is_deprecated: false,
                    is_classvar,
                    is_required,
                    is_readonly,
                    is_kw_only,
                    is_initvar,
                    is_final: is_field_final,
                    is_property: false,
                    has_setter: false,
                    is_static: false,
                    is_classmethod: false,
                    is_abstract: false,
                    has_default,
                    include_in_init,
                    init_alias,
                    defined_in: class.name.clone(),
                });
                let _ = value; // value is not evaluated in pass 1
            }
        }
    }

    if is_enum && !enum_value_types.is_empty() {
        let aggregate = if enum_value_types.iter().all(|ty| *ty == enum_value_types[0]) {
            enum_value_types[0].clone()
        } else {
            Type::Union(enum_value_types.clone())
        };
        fields.entry("_value_".to_string()).or_insert(MemberInfo {
            ty: aggregate.clone(),
            assignment_ty: None,
            declared_type_name: None,
            contains_self_type: false,
            contains_self_return_type: false,
            is_deprecated: false,
            setter_is_deprecated: false,
            is_classvar: false,
            is_required: true,
            is_readonly: false,
            is_kw_only: false,
            is_initvar: false,
            is_final: false,
            is_property: false,
            has_setter: false,
            is_static: false,
            is_classmethod: false,
            is_abstract: false,
            has_default: true,
            include_in_init: false,
            init_alias: None,
            defined_in: class.name.clone(),
        });
        fields.entry("value".to_string()).or_insert(MemberInfo {
            ty: aggregate,
            assignment_ty: None,
            declared_type_name: None,
            contains_self_type: false,
            contains_self_return_type: false,
            is_deprecated: false,
            setter_is_deprecated: false,
            is_classvar: false,
            is_required: true,
            is_readonly: false,
            is_kw_only: false,
            is_initvar: false,
            is_final: false,
            is_property: true,
            has_setter: false,
            is_static: false,
            is_classmethod: false,
            is_abstract: false,
            has_default: true,
            include_in_init: false,
            init_alias: None,
            defined_in: class.name.clone(),
        });
    }

    if !final_field_names.is_empty() {
        decls.final_fields.insert(class.name.clone(), final_field_names);
    }

    let explicit_slots = class.body.iter().find_map(|stmt| {
        let StmtKind::Assign { target, value, .. } = &stmt.kind else { return None; };
        let Pattern::Name(name, _) = target else { return None; };
        if name != "__slots__" {
            return None;
        }
        parse_slots_names(value)
    });
    let slots = if let Some(names) = explicit_slots.clone() {
        Some(names)
    } else if dataclass_slots {
        Some(field_order.iter()
            .filter(|field_name| {
                fields.get(*field_name).is_some_and(|field| !field.is_classvar && !field.is_initvar)
            })
            .cloned()
            .collect())
    } else {
        None
    };
    let dataclass_has_explicit_match_args = class.body.iter().any(|stmt| {
        matches!(&stmt.kind, StmtKind::Assign { target: Pattern::Name(name, _), .. } if name == "__match_args__")
    });

    // Extract methods from body
    let mut methods = HashMap::new();
    let mut method_names = Vec::new();
    let mut final_meths = Vec::new();
    let mut explicit_init_param_names = Vec::new();
    let mut explicit_init_self_type = None;
    let mut explicit_init_params = Vec::new();
    let mut explicit_init_param_kinds = Vec::new();
    let mut explicit_init_param_has_default = Vec::new();
    let mut explicit_init_min_arity = 0usize;
    let mut explicit_init_has_varargs = false;
    let mut explicit_init_has_varkwargs = false;
    let mut has_explicit_new = false;
    let mut explicit_new_cls_type = None;
    let mut explicit_new_param_names = Vec::new();
    let mut explicit_new_params = Vec::new();
    let mut explicit_new_param_kinds = Vec::new();
    let mut explicit_new_param_has_default = Vec::new();
    let mut explicit_new_min_arity = 0usize;
    let mut explicit_new_has_varargs = false;
    let mut explicit_new_has_varkwargs = false;
    let mut explicit_new_return = None;
    let mut explicit_new_returns_instance = false;
    let mut has_explicit_call = false;
    let mut explicit_call_cls_type = None;
    let mut explicit_call_param_names = Vec::new();
    let mut explicit_call_params = Vec::new();
    let mut explicit_call_param_kinds = Vec::new();
    let mut explicit_call_param_has_default = Vec::new();
    let mut explicit_call_min_arity = 0usize;
    let mut explicit_call_has_varargs = false;
    let mut explicit_call_has_varkwargs = false;
    let mut explicit_call_return = None;
    let mut explicit_call_returns_instance = false;

    for stmt in &class.body {
        match &stmt.kind {
            StmtKind::FunDef(fun) => {
                let method_ty = build_method_type(&class.name, fun, fresh, &class_type_vars);
                        let method_meta = build_overload_meta(fun, &class_type_vars);
                if let Some(td_name) = extract_kwargs_unpack_typedict(fun) {
                    decls.method_kwargs_unpack_typedicts.insert(
                        format!("{}.{}", class.name, fun.name),
                        td_name,
                    );
                }
                if fun.name == "__init__" {
                    explicit_init_self_type = fun.params.first()
                        .and_then(|param| param.type_annot.as_ref())
                        .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                    explicit_init_param_names = fun.params.iter()
                        .skip(1)
                        .map(|param| param.name.clone())
                        .collect();
                    explicit_init_params = fun.params.iter()
                        .skip(1)
                        .map(|param| {
                            if let Some(annot) = &param.type_annot {
                                resolve_constructor_self_type(&class.name, annot, &class_type_vars)
                            } else {
                                Type::Unknown
                            }
                        })
                        .collect();
                    explicit_init_param_kinds = fun.params.iter()
                        .skip(1)
                        .map(|param| convert_param_kind(param.kind))
                        .collect();
                    explicit_init_param_has_default = fun.params.iter()
                        .skip(1)
                        .map(|param| param.default.is_some())
                        .collect();
                    explicit_init_min_arity = fun.params.iter()
                        .skip(1)
                        .filter(|param| param.default.is_none() && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs))
                        .count();
                    explicit_init_has_varargs = fun.params.iter()
                        .skip(1)
                        .any(|param| matches!(param.kind, uir::ParamKind::Args));
                    explicit_init_has_varkwargs = fun.params.iter()
                        .skip(1)
                        .any(|param| matches!(param.kind, uir::ParamKind::Kwargs));
                } else if fun.name == "__new__" {
                    has_explicit_new = true;
                    explicit_new_cls_type = fun.params.first()
                        .and_then(|param| param.type_annot.as_ref())
                        .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                    explicit_new_param_names = fun.params.iter()
                        .skip(1)
                        .map(|param| param.name.clone())
                        .collect();
                    explicit_new_params = fun.params.iter()
                        .skip(1)
                        .map(|param| {
                            if let Some(annot) = &param.type_annot {
                                resolve_constructor_self_type(&class.name, annot, &class_type_vars)
                            } else {
                                Type::Unknown
                            }
                        })
                        .collect();
                    explicit_new_param_kinds = fun.params.iter()
                        .skip(1)
                        .map(|param| convert_param_kind(param.kind))
                        .collect();
                    explicit_new_param_has_default = fun.params.iter()
                        .skip(1)
                        .map(|param| param.default.is_some())
                        .collect();
                    explicit_new_min_arity = fun.params.iter()
                        .skip(1)
                        .filter(|param| param.default.is_none() && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs))
                        .count();
                    explicit_new_has_varargs = fun.params.iter()
                        .skip(1)
                        .any(|param| matches!(param.kind, uir::ParamKind::Args));
                    explicit_new_has_varkwargs = fun.params.iter()
                        .skip(1)
                        .any(|param| matches!(param.kind, uir::ParamKind::Kwargs));
                    explicit_new_return = fun.return_type.as_ref()
                        .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                    explicit_new_returns_instance = fun.return_type.as_ref()
                        .is_none_or(|annot| constructor_return_is_instance(&class.name, annot));
                } else if fun.name == "__call__" {
                    has_explicit_call = true;
                    explicit_call_cls_type = fun.params.first()
                        .and_then(|param| param.type_annot.as_ref())
                        .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                    explicit_call_param_names = fun.params.iter()
                        .skip(1)
                        .map(|param| param.name.clone())
                        .collect();
                    explicit_call_params = fun.params.iter()
                        .skip(1)
                        .map(|param| {
                            if let Some(annot) = &param.type_annot {
                                resolve_constructor_self_type(&class.name, annot, &class_type_vars)
                            } else {
                                Type::Unknown
                            }
                        })
                        .collect();
                    explicit_call_param_kinds = fun.params.iter()
                        .skip(1)
                        .map(|param| convert_param_kind(param.kind))
                        .collect();
                    explicit_call_param_has_default = fun.params.iter()
                        .skip(1)
                        .map(|param| param.default.is_some())
                        .collect();
                    explicit_call_min_arity = fun.params.iter()
                        .skip(1)
                        .filter(|param| param.default.is_none() && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs))
                        .count();
                    explicit_call_has_varargs = fun.params.iter()
                        .skip(1)
                        .any(|param| matches!(param.kind, uir::ParamKind::Args));
                    explicit_call_has_varkwargs = fun.params.iter()
                        .skip(1)
                        .any(|param| matches!(param.kind, uir::ParamKind::Kwargs));
                    explicit_call_return = fun.return_type.as_ref()
                        .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                    explicit_call_returns_instance = fun.return_type.as_ref()
                        .map(|annot| metaclass_call_returns_instance(annot, &class_type_vars))
                        .unwrap_or(true);
                }
                method_names.push(fun.name.clone());
                decls.method_meta.insert(format!("{}.{}", class.name, fun.name), method_meta);
                methods.insert(fun.name.clone(), MemberInfo {
                    ty: method_ty,
                    assignment_ty: None,
                    declared_type_name: None,
                    contains_self_type: fundef_contains_self(fun),
                    contains_self_return_type: fundef_return_contains_self(fun),
                    is_deprecated: false,
                    setter_is_deprecated: false,
                    is_classvar: false,
                    is_required: true,
                    is_readonly: false,
                    is_kw_only: false,
                    is_initvar: false,
                    is_final: false,
                    is_property: false,
                    has_setter: false,
                    is_static: false,
                    is_classmethod: false,
                    is_abstract: method_is_abstract(fun, &[]),
                    has_default: false,
                    include_in_init: false,
                    init_alias: None,
                    defined_in: class.name.clone(),
                });
            }
            StmtKind::Decorated { decorators: method_decors, inner } => {
                if let StmtKind::FunDef(fun) = &inner.kind {
                    let is_method_final = method_decors.iter().any(|d| {
                        matches!(&d.kind, ExprKind::Ident(n) if n == "final")
                    });
                    let is_property = method_decors.iter().any(|d| {
                        matches!(&d.kind, ExprKind::Ident(n) if n == "property")
                    });
                    let setter_target = method_decors.iter().find_map(|d| {
                        if let ExprKind::Member { obj, field } = &d.kind {
                            if field == "setter" {
                                if let ExprKind::Ident(name) = &obj.kind {
                                    return Some(name.clone());
                                }
                            }
                        }
                        None
                    });
                    let is_setter = setter_target.is_some();
                    let is_static = method_decors.iter().any(|d| {
                        matches!(&d.kind, ExprKind::Ident(n) if n == "staticmethod")
                    });
                    let is_classmethod = method_decors.iter().any(|d| {
                        matches!(&d.kind, ExprKind::Ident(n) if n == "classmethod")
                    });
                    let is_enum_member_method = is_enum && method_decors.iter().any(|d| {
                        matches!(&d.kind, ExprKind::Ident(n) if n == "member")
                    });
                    let is_overload = method_decors.iter().any(|d| {
                        matches!(&d.kind, ExprKind::Ident(n) if n == "overload")
                    });

                    if is_method_final {
                        final_meths.push(fun.name.clone());
                    }

                    let method_ty = build_method_type(&class.name, fun, fresh, &class_type_vars);
                    let method_meta = build_overload_meta(fun, &class_type_vars);
                    if let Some(td_name) = extract_kwargs_unpack_typedict(fun) {
                        decls.method_kwargs_unpack_typedicts.insert(
                            format!("{}.{}", class.name, fun.name),
                            td_name,
                        );
                    }
                    if is_enum_member_method {
                        let member_value_ty = method_ty.clone();
                        enum_value_types.push(member_value_ty.clone());
                        if !fields.contains_key(&fun.name) {
                            field_order.push(fun.name.clone());
                        }
                        fields.insert(fun.name.clone(), MemberInfo {
                            ty: Type::Record {
                                name: class.name.clone(),
                                fields: vec![
                                    ("_value_".to_string(), member_value_ty.clone()),
                                    ("value".to_string(), member_value_ty),
                                ],
                            },
                            assignment_ty: None,
                            declared_type_name: None,
                            contains_self_type: false,
                            contains_self_return_type: false,
                            is_deprecated: false,
                            setter_is_deprecated: false,
                            is_classvar: false,
                            is_required: true,
                            is_readonly: false,
                            is_kw_only: false,
                            is_initvar: false,
                            is_final: false,
                            is_property: false,
                            has_setter: false,
                            is_static: false,
                            is_classmethod: false,
                            is_abstract: false,
                            has_default: true,
                            include_in_init: false,
                            init_alias: None,
                            defined_in: class.name.clone(),
                        });
                    }
                    method_names.push(fun.name.clone());
                    if fun.name == "__init__" && !is_overload {
                        explicit_init_self_type = fun.params.first()
                            .and_then(|param| param.type_annot.as_ref())
                            .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                        explicit_init_param_names = fun.params.iter()
                            .skip(1)
                            .map(|param| param.name.clone())
                            .collect();
                        explicit_init_params = fun.params.iter()
                            .skip(1)
                            .map(|param| {
                                if let Some(annot) = &param.type_annot {
                                    resolve_constructor_self_type(&class.name, annot, &class_type_vars)
                                } else {
                                    Type::Unknown
                                }
                            })
                            .collect();
                        explicit_init_param_kinds = fun.params.iter()
                            .skip(1)
                            .map(|param| convert_param_kind(param.kind))
                            .collect();
                        explicit_init_param_has_default = fun.params.iter()
                            .skip(1)
                            .map(|param| param.default.is_some())
                            .collect();
                        explicit_init_min_arity = fun.params.iter()
                            .skip(1)
                            .filter(|param| param.default.is_none() && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs))
                            .count();
                        explicit_init_has_varargs = fun.params.iter()
                            .skip(1)
                            .any(|param| matches!(param.kind, uir::ParamKind::Args));
                        explicit_init_has_varkwargs = fun.params.iter()
                            .skip(1)
                            .any(|param| matches!(param.kind, uir::ParamKind::Kwargs));
                    } else if fun.name == "__new__" && !is_overload {
                        has_explicit_new = true;
                        explicit_new_cls_type = fun.params.first()
                            .and_then(|param| param.type_annot.as_ref())
                            .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                        explicit_new_param_names = fun.params.iter()
                            .skip(1)
                            .map(|param| param.name.clone())
                            .collect();
                        explicit_new_params = fun.params.iter()
                            .skip(1)
                            .map(|param| {
                                if let Some(annot) = &param.type_annot {
                                    resolve_constructor_self_type(&class.name, annot, &class_type_vars)
                                } else {
                                    Type::Unknown
                                }
                            })
                            .collect();
                        explicit_new_param_kinds = fun.params.iter()
                            .skip(1)
                            .map(|param| convert_param_kind(param.kind))
                            .collect();
                        explicit_new_param_has_default = fun.params.iter()
                            .skip(1)
                            .map(|param| param.default.is_some())
                            .collect();
                        explicit_new_min_arity = fun.params.iter()
                            .skip(1)
                            .filter(|param| param.default.is_none() && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs))
                            .count();
                        explicit_new_has_varargs = fun.params.iter()
                            .skip(1)
                            .any(|param| matches!(param.kind, uir::ParamKind::Args));
                        explicit_new_has_varkwargs = fun.params.iter()
                            .skip(1)
                            .any(|param| matches!(param.kind, uir::ParamKind::Kwargs));
                        explicit_new_return = fun.return_type.as_ref()
                            .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                        explicit_new_returns_instance = fun.return_type.as_ref()
                            .is_none_or(|annot| constructor_return_is_instance(&class.name, annot));
                    } else if fun.name == "__call__" && !is_overload {
                        has_explicit_call = true;
                        explicit_call_cls_type = fun.params.first()
                            .and_then(|param| param.type_annot.as_ref())
                            .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                        explicit_call_param_names = fun.params.iter()
                            .skip(1)
                            .map(|param| param.name.clone())
                            .collect();
                        explicit_call_params = fun.params.iter()
                            .skip(1)
                            .map(|param| {
                                if let Some(annot) = &param.type_annot {
                                    resolve_constructor_self_type(&class.name, annot, &class_type_vars)
                                } else {
                                    Type::Unknown
                                }
                            })
                            .collect();
                        explicit_call_param_kinds = fun.params.iter()
                            .skip(1)
                            .map(|param| convert_param_kind(param.kind))
                            .collect();
                        explicit_call_param_has_default = fun.params.iter()
                            .skip(1)
                            .map(|param| param.default.is_some())
                            .collect();
                        explicit_call_min_arity = fun.params.iter()
                            .skip(1)
                            .filter(|param| param.default.is_none() && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs))
                            .count();
                        explicit_call_has_varargs = fun.params.iter()
                            .skip(1)
                            .any(|param| matches!(param.kind, uir::ParamKind::Args));
                        explicit_call_has_varkwargs = fun.params.iter()
                            .skip(1)
                            .any(|param| matches!(param.kind, uir::ParamKind::Kwargs));
                        explicit_call_return = fun.return_type.as_ref()
                            .map(|annot| resolve_constructor_self_type(&class.name, annot, &class_type_vars));
                        explicit_call_returns_instance = fun.return_type.as_ref()
                            .map(|annot| metaclass_call_returns_instance(annot, &class_type_vars))
                            .unwrap_or(true);
                    }

                    if is_overload {
                        // Overloaded methods — store under the overloads map
                        let qualified = format!("{}.{}", class.name, fun.name);
                        let mut method_meta = build_overload_meta(fun, &class_type_vars);
                        method_meta.is_deprecated = decorators_contain_deprecated(method_decors);
                        decls.overloads.entry(qualified.clone())
                            .or_default()
                            .push(method_ty);
                        decls.overload_meta.entry(qualified)
                            .or_default()
                            .push(method_meta);
                    } else if is_setter {
                        let setter_name = setter_target.unwrap_or_else(|| fun.name.clone());
                        if let Some(existing) = methods.get_mut(&setter_name) {
                            existing.has_setter = true;
                            existing.is_abstract |= method_is_abstract(fun, method_decors);
                            existing.setter_is_deprecated |= decorators_contain_deprecated(method_decors);
                        } else {
                            methods.insert(setter_name, MemberInfo {
                                ty: method_ty,
                                assignment_ty: None,
                                declared_type_name: None,
                                contains_self_type: fundef_contains_self(fun),
                                contains_self_return_type: fundef_return_contains_self(fun),
                                is_deprecated: false,
                                setter_is_deprecated: decorators_contain_deprecated(method_decors),
                                is_classvar: false,
                                is_required: true,
                                is_readonly: false,
                                is_kw_only: false,
                                is_initvar: false,
                                is_final: is_method_final,
                                is_property: true,
                                has_setter: true,
                                is_static,
                                is_classmethod,
                                is_abstract: method_is_abstract(fun, method_decors),
                                has_default: false,
                                include_in_init: false,
                                init_alias: None,
                                defined_in: class.name.clone(),
                            });
                        }
                    } else {
                        let mut method_meta = method_meta;
                        method_meta.is_deprecated = decorators_contain_deprecated(method_decors);
                        decls.method_meta.insert(format!("{}.{}", class.name, fun.name), method_meta);
                        methods.insert(fun.name.clone(), MemberInfo {
                            ty: method_ty,
                            assignment_ty: None,
                            declared_type_name: None,
                            contains_self_type: fundef_contains_self(fun),
                            contains_self_return_type: fundef_return_contains_self(fun),
                            is_deprecated: decorators_contain_deprecated(method_decors),
                            setter_is_deprecated: false,
                            is_classvar: false,
                            is_required: true,
                            is_readonly: false,
                            is_kw_only: false,
                            is_initvar: false,
                            is_final: is_method_final,
                            is_property,
                            has_setter: false,
                            is_static,
                            is_classmethod,
                            is_abstract: method_is_abstract(fun, method_decors),
                            has_default: false,
                            include_in_init: false,
                            init_alias: None,
                            defined_in: class.name.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    if !base_names.iter().any(|b| decls.classes.get(b).is_some_and(|info| info.is_protocol) || b == "Protocol") {
        for stmt in &class.body {
            match &stmt.kind {
                StmtKind::FunDef(fun) if fun.name == "__init__" => {
                    collect_instance_fields_from_init_body(
                        &fun.body,
                        &class.name,
                        &class_type_vars,
                        &mut fields,
                        &mut field_order,
                    );
                }
                StmtKind::Decorated { inner, .. } => {
                    if let StmtKind::FunDef(fun) = &inner.kind {
                        if fun.name == "__init__" {
                            collect_instance_fields_from_init_body(
                                &fun.body,
                                &class.name,
                                &class_type_vars,
                                &mut fields,
                                &mut field_order,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }


    // Inherit methods from parents (shallow — full MRO is deferred)
    for parent in &base_names {
        if let Some(parent_methods) = decls.class_methods.get(parent).cloned() {
            for m in parent_methods {
                if !method_names.contains(&m) {
                    method_names.push(m);
                }
            }
        }
        // Inherit @final methods
        if let Some(parent_finals) = decls.final_methods.get(parent).cloned() {
            for m in parent_finals {
                if !final_meths.contains(&m) {
                    final_meths.push(m);
                }
            }
        }
    }

    if !method_names.is_empty() {
        decls.class_methods.insert(class.name.clone(), method_names);
    }
    if !final_meths.is_empty() {
        decls.final_methods.insert(class.name.clone(), final_meths);
    }

    let has_explicit_init = class.body.iter().any(|stmt| {
        matches!(&stmt.kind, StmtKind::FunDef(fun) if fun.name == "__init__")
            || matches!(&stmt.kind, StmtKind::Decorated { inner, .. }
                if matches!(&inner.kind, StmtKind::FunDef(fun) if fun.name == "__init__"))
    });
    let has_initvar_field = class.body.iter().any(|stmt| {
        matches!(&stmt.kind,
            StmtKind::Assign {
                target: Pattern::Name(_, _),
                type_annot: Some(annot),
                ..
            } if annot_contains_initvar(annot))
    });
    let has_unsupported_field_config = class.body.iter().any(|stmt| {
        matches!(&stmt.kind,
            StmtKind::Assign {
                target: Pattern::Name(_, _),
                value,
                ..
            } if field_uses_unsupported_dataclass_features(value, &dataclass_field_specifiers))
    });
    let has_unknown_init_field = field_order.iter().any(|name| {
        fields.get(name).is_some_and(|field| {
            if !field.include_in_init || field.has_default {
                return false;
            }
            let init_ty = field.assignment_ty.as_ref().unwrap_or(&field.ty);
            matches!(init_ty, Type::Unknown)
        })
    });
    let mut seen_default_init_field = false;
    let mut has_default_order_violation = false;
    for name in &field_order {
        let Some(field) = fields.get(name) else { continue; };
        if !field.include_in_init || field.is_kw_only {
            continue;
        }
        if field.has_default {
            seen_default_init_field = true;
        } else if seen_default_init_field {
            has_default_order_violation = true;
            break;
        }
    }
    let dataclass_simple_ctor = is_dataclass
        && dataclass_init
        && (base_names.is_empty() || dataclass_transform_generated)
        && class.type_params.is_empty()
        && !has_explicit_init
        && !has_initvar_field
        && !has_unsupported_field_config
        && !has_unknown_init_field
        && !has_default_order_violation;

    // Generic param count tracking
    {
        let has_variadic = type_params
            .iter()
            .any(|tp| matches!(tp.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec));
        let param_count = if !type_params.is_empty() && !has_variadic {
            Some(type_params.len())
        } else {
            // Check bases for Generic[T, S]
            let mut count = None;
            for base in &class.bases {
                if let ExprKind::Index { obj, index } = &base.kind {
                    if let ExprKind::Ident(name) = &obj.kind {
                        if name == "Generic" {
                            let is_variadic_or_paramspec = |e: &Expr| {
                                matches!(&e.kind, ExprKind::Starred(_))
                                    || decls.type_vars.get(match &e.kind {
                                        ExprKind::Ident(n) => n.as_str(),
                                        _ => "",
                                    }).map_or(false, |tv| {
                                        matches!(tv.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec)
                                    })
                            };
                            let variadic = match &index.kind {
                                ExprKind::Tuple(elts) => elts.iter().any(is_variadic_or_paramspec),
                                _ => is_variadic_or_paramspec(index),
                            };
                            if !variadic {
                                count = Some(match &index.kind {
                                    ExprKind::Tuple(elts) => elts.len(),
                                    _ => 1,
                                });
                            }
                            break;
                        }
                    }
                }
            }
            count
        };
        if let Some(n) = param_count {
            decls.generic_param_count.insert(class.name.clone(), n);
        }
    }

    // Build ClassInfo
    let class_info = ClassInfo {
        name: class.name.clone(),
        type_params,
        bases: base_names,
        base_types: extract_class_base_types(&class.bases, &class_type_vars),
        metaclass_name: metaclass_name.clone(),
        fields,
        field_order,
        methods,
        mro: vec![class.name.clone()], // Simplified MRO — just self for now
        is_protocol,
        is_runtime_checkable,
        is_abstract,
        is_final,
        is_typeddict,
        typeddict_total,
        typeddict_closed,
        typeddict_extra_items,
        typeddict_extra_items_readonly,
        is_enum,
        is_dataclass,
        dataclass_init,
        dataclass_match_args,
        dataclass_has_explicit_match_args,
        dataclass_eq,
        dataclass_order,
        dataclass_unsafe_hash,
        dataclass_frozen,
        dataclass_slots,
        dataclass_transform_generated,
        slots,
        dataclass_simple_ctor,
        has_explicit_init,
        explicit_init_self_type,
        explicit_init_param_names,
        explicit_init_params,
        explicit_init_param_kinds,
        explicit_init_param_has_default,
        explicit_init_min_arity,
        explicit_init_has_varargs,
        explicit_init_has_varkwargs,
        has_explicit_new,
        explicit_new_cls_type,
        explicit_new_param_names,
        explicit_new_params,
        explicit_new_param_kinds,
        explicit_new_param_has_default,
        explicit_new_min_arity,
        explicit_new_has_varargs,
        explicit_new_has_varkwargs,
        explicit_new_return,
        explicit_new_returns_instance,
        has_explicit_call,
        explicit_call_cls_type,
        explicit_call_param_names,
        explicit_call_params,
        explicit_call_param_kinds,
        explicit_call_param_has_default,
        explicit_call_min_arity,
        explicit_call_has_varargs,
        explicit_call_has_varkwargs,
        explicit_call_return,
        explicit_call_returns_instance,
        is_namedtuple,
    };

    if let Some(info) = propagated_dataclass_transform {
        decls.dataclass_transforms.insert(class.name.clone(), info);
    }

    if let Some(info) = parse_dataclass_transform_info(decorators) {
        decls.dataclass_transforms.insert(class.name.clone(), info);
    }

    decls.classes.insert(class.name.clone(), class_info);
}

fn collect_instance_fields_from_init_body(
    body: &[Stmt],
    class_name: &str,
    type_vars: &HashMap<String, TypeVarDef>,
    fields: &mut HashMap<String, MemberInfo>,
    field_order: &mut Vec<String>,
) {
    for stmt in body {
        match &stmt.kind {
            StmtKind::Reassign { target, value } => {
                let ExprKind::Member { obj, field } = &target.kind else { continue; };
                let ExprKind::Ident(name) = &obj.kind else { continue; };
                if name != "self" || fields.contains_key(field) {
                    continue;
                }
                let ty = infer_decl_expr_type(value, type_vars);
                field_order.push(field.clone());
                fields.insert(field.clone(), MemberInfo {
                    ty,
                    assignment_ty: None,
                    declared_type_name: None,
                    contains_self_type: false,
                    contains_self_return_type: false,
                    is_deprecated: false,
                    setter_is_deprecated: false,
                    is_classvar: false,
                    is_required: true,
                    is_readonly: false,
                    is_kw_only: false,
                    is_initvar: false,
                    is_final: false,
                    is_property: false,
                    has_setter: false,
                    is_static: false,
                    is_classmethod: false,
                    is_abstract: false,
                    has_default: true,
                    include_in_init: false,
                    init_alias: None,
                    defined_in: class_name.to_string(),
                });
            }
            StmtKind::AnnReassign { target, type_annot, .. } => {
                let ExprKind::Member { obj, field } = &target.kind else { continue; };
                let ExprKind::Ident(name) = &obj.kind else { continue; };
                if name != "self" || fields.contains_key(field) {
                    continue;
                }
                let contains_self_type = annot_contains_self(type_annot);
                let ty = if contains_self_type {
                    resolve_constructor_annot(type_annot, class_name, type_vars)
                } else {
                    resolve_annot(type_annot, type_vars)
                };
                field_order.push(field.clone());
                fields.insert(field.clone(), MemberInfo {
                    ty,
                    assignment_ty: None,
                    declared_type_name: annot_outer_type_name(type_annot),
                    contains_self_type,
                    contains_self_return_type: false,
                    is_deprecated: false,
                    setter_is_deprecated: false,
                    is_classvar: false,
                    is_required: true,
                    is_readonly: false,
                    is_kw_only: false,
                    is_initvar: false,
                    is_final: false,
                    is_property: false,
                    has_setter: false,
                    is_static: false,
                    is_classmethod: false,
                    is_abstract: false,
                    has_default: true,
                    include_in_init: false,
                    init_alias: None,
                    defined_in: class_name.to_string(),
                });
            }
            _ => {}
        }
    }
}

fn called_expr_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.as_str()),
        _ => None,
    }
}

fn is_dataclass_field_specifier(name: &str, field_specifiers: &[String]) -> bool {
    name == "field" || field_specifiers.iter().any(|specifier| specifier == name)
}

fn field_specifier_signature<'a>(
    func_name: &str,
    kwargs: &[(String, Expr)],
    decls: &'a Declarations,
) -> Option<&'a OverloadSigMeta> {
    let mut candidates: Vec<&OverloadSigMeta> = decls
        .overload_meta
        .get(func_name)
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    if candidates.is_empty()
        && let Some(meta) = decls.function_meta.get(func_name)
    {
        candidates.push(meta);
    }
    candidates
        .into_iter()
        .filter(|meta| {
            kwargs.iter().all(|(kw, _)| {
                meta.params
                    .iter()
                    .any(|param| param.name.as_deref() == Some(kw.as_str()))
            }) && meta.params.iter().all(|param| {
                param.has_default
                    || param.kind == uir::ParamKind::Args
                    || param.kind == uir::ParamKind::Kwargs
                    || kwargs
                        .iter()
                        .any(|(kw, _)| param.name.as_deref() == Some(kw.as_str()))
            })
        })
        .max_by_key(|meta| {
            meta.params
                .iter()
                .filter(|param| {
                    !param.has_default
                        && kwargs
                            .iter()
                            .any(|(kw, _)| param.name.as_deref() == Some(kw.as_str()))
                })
                .count()
        })
}

fn field_specifier_effective_bool(
    value: &Expr,
    field_specifiers: &[String],
    decls: &Declarations,
    kw_name: &str,
) -> Option<bool> {
    let ExprKind::Call { func, kwargs, .. } = &value.kind else {
        return None;
    };
    let func_name = called_expr_name(func)?;
    if !is_dataclass_field_specifier(func_name, field_specifiers) {
        return None;
    }
    if let Some(explicit) = kwargs.iter().find_map(|(name, value)| {
        if name == kw_name {
            match value.kind {
                ExprKind::Bool(v) => Some(v),
                _ => None,
            }
        } else {
            None
        }
    }) {
        return Some(explicit);
    }
    let meta = field_specifier_signature(func_name, kwargs, decls)?;
    let param = meta
        .params
        .iter()
        .find(|param| param.name.as_deref() == Some(kw_name))?;
    param.literal_bool.or(param.default_bool)
}

fn field_has_default_value(value: &Expr, field_specifiers: &[String], decls: &Declarations) -> bool {
    match &value.kind {
        ExprKind::Call { func, kwargs, .. } => {
            if let Some(name) = called_expr_name(func).filter(|name| is_dataclass_field_specifier(name, field_specifiers)) {
                if kwargs.iter().any(|(name, _)| matches!(name.as_str(), "default" | "default_factory")) {
                    true
                } else {
                    field_specifier_signature(name, kwargs, decls).is_some_and(|meta| {
                        meta.params.iter().any(|param| {
                            matches!(param.name.as_deref(), Some("default") | Some("default_factory"))
                                && param.has_default
                        })
                    })
                }
            } else {
                true
            }
        }
        _ => true,
    }
}

fn infer_decl_expr_type(value: &Expr, type_vars: &HashMap<String, TypeVarDef>) -> Type {
    match &value.kind {
        ExprKind::Int(_) => Type::Int,
        ExprKind::Float(_) => Type::Float,
        ExprKind::Bool(_) => Type::Bool,
        ExprKind::Str(_) => Type::Str,
        ExprKind::None => Type::None,
        ExprKind::Tuple(items) => Type::Tuple(
            items.iter()
                .map(|item| infer_decl_expr_type(item, type_vars))
                .collect(),
        ),
        ExprKind::List(items) => {
            if items.is_empty() {
                Type::List(Box::new(Type::Unknown))
            } else {
                let first = infer_decl_expr_type(&items[0], type_vars);
                if items
                    .iter()
                    .skip(1)
                    .all(|item| infer_decl_expr_type(item, type_vars) == first)
                {
                    Type::List(Box::new(first))
                } else {
                    Type::List(Box::new(Type::Unknown))
                }
            }
        }
        ExprKind::Dict(pairs) => {
            if pairs.is_empty() {
                Type::Dict(Box::new(Type::Unknown), Box::new(Type::Unknown))
            } else {
                let (first_key, first_value) = &pairs[0];
                let key_ty = infer_decl_expr_type(first_key, type_vars);
                let value_ty = infer_decl_expr_type(first_value, type_vars);
                if pairs.iter().skip(1).all(|(key, value)| {
                    infer_decl_expr_type(key, type_vars) == key_ty
                        && infer_decl_expr_type(value, type_vars) == value_ty
                }) {
                    Type::Dict(Box::new(key_ty), Box::new(value_ty))
                } else {
                    Type::Dict(Box::new(Type::Unknown), Box::new(Type::Unknown))
                }
            }
        }
        ExprKind::Index { obj, index } => {
            if let ExprKind::Ident(name) = &obj.kind {
                if let Some(tv) = type_vars.get(name) {
                    return Type::Var(tv.id);
                }
            }
            let _ = index;
            Type::Unknown
        }
        _ => Type::Unknown,
    }
}

fn field_is_excluded_from_init(value: &Expr, field_specifiers: &[String], decls: &Declarations) -> bool {
    field_specifier_effective_bool(value, field_specifiers, decls, "init") == Some(false)
}

fn field_uses_unsupported_dataclass_features(value: &Expr, field_specifiers: &[String]) -> bool {
    match &value.kind {
        ExprKind::Call { func, args, .. } => {
            if called_expr_name(func).is_some_and(|name| is_dataclass_field_specifier(name, field_specifiers)) {
                !args.is_empty()
            } else {
                false
            }
        }
        _ => false,
    }
}

fn parse_slots_names(value: &Expr) -> Option<Vec<String>> {
    match &value.kind {
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            let mut names = Vec::new();
            for item in items {
                let ExprKind::Str(name) = &item.kind else { return None; };
                names.push(name.clone());
            }
            Some(names)
        }
        ExprKind::Str(name) => Some(vec![name.clone()]),
        _ => None,
    }
}

fn field_kw_only_override(value: &Expr, field_specifiers: &[String], decls: &Declarations) -> Option<bool> {
    field_specifier_effective_bool(value, field_specifiers, decls, "kw_only")
}

fn field_assignment_type(
    value: &Expr,
    field_specifiers: &[String],
    decls: &Declarations,
) -> Option<Type> {
    let ExprKind::Call { func, kwargs, .. } = &value.kind else {
        return None;
    };
    if !called_expr_name(func).is_some_and(|name| is_dataclass_field_specifier(name, field_specifiers)) {
        return None;
    }
    let converter = kwargs.iter().find_map(|(name, value)| {
        if name == "converter" {
            Some(value)
        } else {
            None
        }
    })?;
    converter_input_type(converter, decls)
}

fn converter_input_type(expr: &Expr, decls: &Declarations) -> Option<Type> {
    let name = match &expr.kind {
        ExprKind::Ident(name) => name.as_str(),
        ExprKind::Member { field, .. } => field.as_str(),
        _ => return None,
    };
    if name == "dict" {
        return Some(Type::Unknown);
    }
    if let Some(fun_ty) = decls.functions.get(name)
        && let Some(param_ty) = callable_first_param_type(fun_ty)
    {
        return Some(param_ty);
    }
    if let Some(overloads) = decls.overloads.get(name) {
        let mut params = Vec::new();
        for overload in overloads {
            if let Some(param_ty) = callable_first_param_type(overload) {
                params.push(param_ty);
            }
        }
        if let Some(first) = params.first().cloned() {
            if params.len() == 1 {
                return Some(first);
            }
            return Some(Type::Union(params));
        }
    }
    let class_info = decls.classes.get(name)?;
    if class_info.has_explicit_init
        && let Some(param_ty) = class_info.explicit_init_params.first()
    {
        return Some(param_ty.clone());
    }
    if class_info.has_explicit_new
        && let Some(param_ty) = class_info.explicit_new_params.first()
    {
        return Some(param_ty.clone());
    }
    None
}

fn callable_first_param_type(ty: &Type) -> Option<Type> {
    match ty {
        Type::Fun { params, .. } => params.first().cloned(),
        _ => None,
    }
}

fn field_init_alias(value: &Expr, field_specifiers: &[String]) -> Option<String> {
    match &value.kind {
        ExprKind::Call { func, kwargs, .. } => {
            if called_expr_name(func).is_some_and(|name| is_dataclass_field_specifier(name, field_specifiers)) {
                kwargs.iter().find_map(|(name, value)| {
                    if name == "alias" {
                        match &value.kind {
                            ExprKind::Str(v) => Some(v.clone()),
                            _ => None,
                        }
                    } else {
                        None
                    }
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

fn annot_is_kw_only_marker(annot: &TypeAnnot) -> bool {
    matches!(&annot.kind, TypeAnnotKind::Named(name) if name == "KW_ONLY")
}

fn annot_outer_type_name(annot: &TypeAnnot) -> Option<String> {
    match &annot.kind {
        TypeAnnotKind::Named(name) => Some(name.clone()),
        TypeAnnotKind::Subscript { name, .. } => Some(name.clone()),
        _ => None,
    }
}

fn annot_contains_initvar(annot: &TypeAnnot) -> bool {
    match &annot.kind {
        TypeAnnotKind::Named(n) => n == "InitVar",
        TypeAnnotKind::Subscript { name, args } => {
            name == "InitVar" || args.iter().any(annot_contains_initvar)
        }
        TypeAnnotKind::Union(types) => types.iter().any(annot_contains_initvar),
        TypeAnnotKind::Optional(inner) => annot_contains_initvar(inner),
        TypeAnnotKind::Callable { params, ret, .. } => {
            params.iter().any(annot_contains_initvar) || annot_contains_initvar(ret)
        }
        _ => false,
    }
}

fn annot_contains_self(annot: &TypeAnnot) -> bool {
    match &annot.kind {
        TypeAnnotKind::Named(name) => name == "Self",
        TypeAnnotKind::StringExpr(text) => text.contains("Self"),
        TypeAnnotKind::Subscript { args, .. } => args.iter().any(annot_contains_self),
        TypeAnnotKind::Union(types) | TypeAnnotKind::TypeList(types) => {
            types.iter().any(annot_contains_self)
        }
        TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => annot_contains_self(inner),
        TypeAnnotKind::Callable { params, ret, .. } => {
            params.iter().any(annot_contains_self) || annot_contains_self(ret)
        }
        TypeAnnotKind::NatBinOp { left, right, .. } => {
            annot_contains_self(left) || annot_contains_self(right)
        }
        _ => false,
    }
}

fn fundef_contains_self(fun: &FunDef) -> bool {
    fun.params
        .iter()
        .any(|param| param.type_annot.as_ref().is_some_and(annot_contains_self))
        || fun.return_type.as_ref().is_some_and(annot_contains_self)
}

fn fundef_return_contains_self(fun: &FunDef) -> bool {
    fun.return_type.as_ref().is_some_and(annot_contains_self)
}

fn typed_dict_field_required(annot: &TypeAnnot, default_total: bool) -> bool {
    match &annot.kind {
        TypeAnnotKind::Subscript { name, args } => {
            if name == "Required" {
                true
            } else if name == "NotRequired" {
                false
            } else if name == "Annotated" && !args.is_empty() {
                typed_dict_field_required(&args[0], default_total)
            } else if name == "ReadOnly" && !args.is_empty() {
                typed_dict_field_required(&args[0], default_total)
            } else {
                default_total
            }
        }
        _ => default_total,
    }
}

fn annot_contains_readonly(annot: &TypeAnnot) -> bool {
    match &annot.kind {
        TypeAnnotKind::Named(name) => name == "ReadOnly",
        TypeAnnotKind::Subscript { name, args } => {
            name == "ReadOnly" || args.iter().any(annot_contains_readonly)
        }
        TypeAnnotKind::Union(types) => types.iter().any(annot_contains_readonly),
        TypeAnnotKind::Optional(inner) => annot_contains_readonly(inner),
        TypeAnnotKind::Callable { params, ret, .. } => {
            params.iter().any(annot_contains_readonly) || annot_contains_readonly(ret)
        }
        _ => false,
    }
}

fn extract_typeddict_total(bases: &[Expr]) -> Option<bool> {
    extract_bool_class_kwarg(bases, "total")
}

fn extract_typeddict_closed(bases: &[Expr]) -> Option<bool> {
    extract_bool_class_kwarg(bases, "closed")
}

fn extract_typeddict_extra_items(
    bases: &[Expr],
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<Type> {
    extract_class_kwarg_expr(bases, "extra_items")
        .and_then(|expr| resolve_type_expr(expr, type_vars))
}

fn extract_typeddict_extra_items_readonly(bases: &[Expr]) -> bool {
    extract_class_kwarg_expr(bases, "extra_items")
        .is_some_and(typed_dict_expr_contains_readonly)
}

fn extract_bool_class_kwarg(bases: &[Expr], name: &str) -> Option<bool> {
    extract_class_kwarg_expr(bases, name).and_then(|expr| match &expr.kind {
        ExprKind::Bool(v) => Some(*v),
        _ => None,
    })
}

fn extract_class_kwarg_expr<'a>(bases: &'a [Expr], name: &str) -> Option<&'a Expr> {
    let mut i = 0usize;
    while i + 2 < bases.len() {
        if matches!(&bases[i].kind, ExprKind::Ident(kw) if kw == name)
            && matches!(&bases[i + 1].kind, ExprKind::Ident(eq) if eq == "=")
        {
            return Some(&bases[i + 2]);
        }
        i += 1;
    }
    None
}

/// Build a function type from a FunDef's annotations only (no body inference).
fn build_method_type(
    class_name: &str,
    fun: &FunDef,
    fresh: &mut DeclFresh,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Type {
    let resolve_method_annot =
        |annot: &TypeAnnot| resolve_constructor_self_type(class_name, annot, type_vars);
    let param_types: Vec<Type> = fun.params.iter().map(|p| {
        if let Some(annot) = &p.type_annot {
            resolve_method_annot(annot)
        } else {
            Type::Unknown
        }
    }).collect();

    let ret_ty = if let Some(rt) = &fun.return_type {
        resolve_method_annot(rt)
    } else {
        Type::Unknown
    };

    let effect = EffectRow::Var(fresh.fresh_effect_var());
    Type::Fun {
        params: param_types,
        effect,
        ret: Box::new(ret_ty),
    }
}

fn method_is_abstract(fun: &FunDef, decorators: &[Expr]) -> bool {
    if decorators.iter().any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "abstractmethod")) {
        return true;
    }
    if fun.body.is_empty() {
        return true;
    }
    if fun.body.len() == 1 {
        match &fun.body[0].kind {
            StmtKind::Expr(expr) if matches!(expr.kind, ExprKind::Ellipsis) => return true,
            StmtKind::Raise { exception, .. } => {
                if let Some(exception) = exception {
                    if matches!(&exception.kind, ExprKind::Ident(name) if name == "NotImplementedError") {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn resolve_constructor_self_type(
    class_name: &str,
    annot: &TypeAnnot,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Type {
    match &annot.kind {
        TypeAnnotKind::Named(name) => {
            if let Some(parsed) = parse_constructor_type_expr(name, class_name, type_vars) {
                parsed
            } else if constructor_self_name_matches(name) || name == class_name {
                Type::Record {
                    name: class_name.to_string(),
                    fields: vec![],
                }
            } else {
                resolve_annot(annot, type_vars)
            }
        }
        TypeAnnotKind::StringExpr(text) => {
            if let Some(parsed) = parse_constructor_type_expr(text, class_name, type_vars) {
                parsed
            } else {
                resolve_annot(annot, type_vars)
            }
        }
        TypeAnnotKind::Subscript { name, args } if matches!(name.as_str(), "Type" | "type") && args.len() == 1 => {
            Type::TypeType(Box::new(resolve_constructor_self_type(class_name, &args[0], type_vars)))
        }
        TypeAnnotKind::Subscript { name, args } if name == class_name => Type::Record {
            name: class_name.to_string(),
            fields: vec![(
                "__type_args__".to_string(),
                Type::Tuple(args.iter().map(|arg| resolve_annot(arg, type_vars)).collect()),
            )],
        },
        TypeAnnotKind::Union(types) => {
            let resolved: Vec<Type> = types
                .iter()
                .map(|t| resolve_constructor_self_type(class_name, t, type_vars))
                .collect();
            if resolved.len() == 2 {
                if resolved[0] == Type::None {
                    return Type::Optional(Box::new(resolved[1].clone()));
                }
                if resolved[1] == Type::None {
                    return Type::Optional(Box::new(resolved[0].clone()));
                }
            }
            Type::Union(resolved)
        }
        _ => resolve_annot(annot, type_vars),
    }
}

fn constructor_self_name_matches(name: &str) -> bool {
    name == "Self" || name.rsplit('.').next().is_some_and(|segment| segment == "Self")
}

fn constructor_return_is_instance(class_name: &str, annot: &TypeAnnot) -> bool {
    match &annot.kind {
        TypeAnnotKind::Named(name) => {
            if let Some(parsed) = parse_constructor_type_expr(name, class_name, &HashMap::new()) {
                matches!(parsed, Type::Record { name, .. } if name == class_name)
            } else {
                constructor_self_name_matches(name) || name == class_name
            }
        }
        TypeAnnotKind::StringExpr(text) => {
            if let Some(parsed) = parse_constructor_type_expr(text, class_name, &HashMap::new()) {
                matches!(parsed, Type::Record { name, .. } if name == class_name)
            } else {
                constructor_self_name_matches(text) || text == class_name
            }
        }
        TypeAnnotKind::Subscript { name, args } if matches!(name.as_str(), "Type" | "type") && args.len() == 1 => {
            constructor_return_is_instance(class_name, &args[0])
        }
        TypeAnnotKind::Subscript { name, .. } => name == class_name,
        _ => false,
    }
}

fn metaclass_call_returns_instance(
    annot: &TypeAnnot,
    type_vars: &HashMap<String, TypeVarDef>,
) -> bool {
    match &annot.kind {
        TypeAnnotKind::Named(name) => type_vars.contains_key(name) || name == "Self",
        TypeAnnotKind::Subscript { name, args } if matches!(name.as_str(), "Type" | "type") && args.len() == 1 => {
            metaclass_call_returns_instance(&args[0], type_vars)
        }
        _ => false,
    }
}

pub(crate) fn parse_constructor_type_expr(
    expr: &str,
    class_name: &str,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<Type> {
    let normalized = expr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let parse_src = if normalized.is_empty() { expr.trim() } else { normalized.as_str() };
    if parse_src.is_empty() {
        return None;
    }
    let tokens = dx_parser::Lexer::new(parse_src, 0).tokenize();
    let mut parser = dx_parser::Parser::new(tokens);
    let annot = parser.parse_type_annot_fragment_complete()?;
    Some(resolve_constructor_annot(&annot, class_name, type_vars))
}

fn resolve_constructor_annot(
    annot: &TypeAnnot,
    class_name: &str,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Type {
    fn normalize_tuple_type(prefix: Vec<Type>, middle: Option<TupleMiddle>, suffix: Vec<Type>) -> Type {
        match middle {
            None => {
                let mut items = prefix;
                items.extend(suffix);
                Type::Tuple(items)
            }
            Some(TupleMiddle::Unbounded(inner)) if prefix.is_empty() && suffix.is_empty() => {
                Type::TupleVar(inner)
            }
            Some(middle) => Type::TupleShape(TupleShape { prefix, middle: Some(middle), suffix }),
        }
    }

    fn resolve_tuple_annot(args: &[TypeAnnot], class_name: &str, type_vars: &HashMap<String, TypeVarDef>) -> Type {
        if args.len() == 1 && matches!(args[0].kind, TypeAnnotKind::TypeList(ref items) if items.is_empty()) {
            return Type::Tuple(Vec::new());
        }
        let mut prefix = Vec::new();
        let mut suffix = Vec::new();
        let mut middle: Option<TupleMiddle> = None;
        let mut idx = 0usize;
        while idx < args.len() {
            let arg = &args[idx];
            match &arg.kind {
                TypeAnnotKind::Ellipsis => {
                    idx += 1;
                }
                TypeAnnotKind::Unpack(inner) => {
                    match resolve_constructor_annot(inner, class_name, type_vars) {
                        Type::Tuple(items) => {
                            if middle.is_some() {
                                suffix.extend(items);
                            } else {
                                prefix.extend(items);
                            }
                        }
                        Type::TupleVar(inner_ty) => {
                            if middle.is_none() {
                                middle = Some(TupleMiddle::Unbounded(inner_ty));
                            }
                        }
                        Type::TupleShape(shape) => {
                            prefix.extend(shape.prefix);
                            if middle.is_none() {
                                middle = shape.middle;
                            }
                            suffix.extend(shape.suffix);
                        }
                        Type::Var(id)
                            if type_vars.values().any(|tv| tv.id == id && matches!(tv.kind, TypeVarKind::TypeVarTuple)) =>
                        {
                            if middle.is_none() {
                                middle = Some(TupleMiddle::TypeVarTuple(id));
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                _ if idx + 1 < args.len() && matches!(args[idx + 1].kind, TypeAnnotKind::Ellipsis) => {
                    if middle.is_none() && idx == 0 && idx + 2 == args.len() {
                        middle = Some(TupleMiddle::Unbounded(Box::new(
                            resolve_constructor_annot(arg, class_name, type_vars),
                        )));
                    }
                    idx += 2;
                }
                _ => {
                    let item = resolve_constructor_annot(arg, class_name, type_vars);
                    if middle.is_some() {
                        suffix.push(item);
                    } else {
                        prefix.push(item);
                    }
                    idx += 1;
                }
            }
        }
        normalize_tuple_type(prefix, middle, suffix)
    }

    fn resolve_callable_param_annots(
        params: &[TypeAnnot],
        class_name: &str,
        type_vars: &HashMap<String, TypeVarDef>,
    ) -> Vec<Type> {
        if params.len() == 1 {
            match &params[0].kind {
                TypeAnnotKind::TypeList(items) => {
                    return items
                        .iter()
                        .map(|item| resolve_constructor_annot(item, class_name, type_vars))
                        .collect();
                }
                TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis => return vec![Type::Unknown],
                TypeAnnotKind::Named(name)
                    if type_vars
                        .get(name)
                        .is_some_and(|tv| matches!(tv.kind, TypeVarKind::ParamSpec)) =>
                {
                    return vec![Type::Var(type_vars[name].id)];
                }
                TypeAnnotKind::Subscript { name, args } if name == "Concatenate" && !args.is_empty() => {
                    return args
                        .iter()
                        .map(|arg| {
                            if matches!(arg.kind, TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                                Type::Unknown
                            } else {
                                resolve_constructor_annot(arg, class_name, type_vars)
                            }
                        })
                        .collect();
                }
                _ => {}
            }
        }
        params
            .iter()
            .map(|param| resolve_constructor_annot(param, class_name, type_vars))
            .collect()
    }

    match &annot.kind {
        TypeAnnotKind::Named(name) => match name.as_str() {
            "Self" if !class_name.is_empty() => Type::Record {
                name: class_name.to_string(),
                fields: vec![],
            },
            other if !class_name.is_empty() && other == class_name => Type::Record {
                name: class_name.to_string(),
                fields: vec![],
            },
            "int" => Type::Int,
            "float" => Type::Float,
            "complex" => Type::Complex,
            "bool" => Type::Bool,
            "str" => Type::Str,
            "bytes" => Type::Bytes,
            "Any" => Type::Any,
            "Never" | "NoReturn" => Type::Never,
            "None" | "NoneType" => Type::None,
            other => {
                if let Some(tv) = type_vars.get(other) {
                    Type::Var(tv.id)
                } else {
                    Type::Record {
                        name: other.to_string(),
                        fields: vec![],
                    }
                }
            }
        },
        TypeAnnotKind::StringExpr(text) => {
            parse_constructor_type_expr(text, class_name, type_vars).unwrap_or(Type::Unknown)
        }
        TypeAnnotKind::Subscript { name, args } => match name.as_str() {
            "list" | "List" if args.len() == 1 => {
                Type::List(Box::new(resolve_constructor_annot(&args[0], class_name, type_vars)))
            }
            "dict" | "Dict" if args.len() == 2 => {
                let k = resolve_constructor_annot(&args[0], class_name, type_vars);
                let v = resolve_constructor_annot(&args[1], class_name, type_vars);
                Type::Dict(Box::new(k), Box::new(v))
            }
            "Mapping" | "MutableMapping" if args.len() == 2 => {
                let k = resolve_constructor_annot(&args[0], class_name, type_vars);
                let v = resolve_constructor_annot(&args[1], class_name, type_vars);
                Type::Mapping(Box::new(k), Box::new(v))
            }
            "tuple" | "Tuple" => resolve_tuple_annot(args, class_name, type_vars),
            "Optional" if args.len() == 1 => {
                Type::Optional(Box::new(resolve_constructor_annot(&args[0], class_name, type_vars)))
            }
            "set" | "Set" if args.len() == 1 => {
                Type::Set(Box::new(resolve_constructor_annot(&args[0], class_name, type_vars)))
            }
            "frozenset" | "FrozenSet" if args.len() == 1 => {
                Type::FrozenSet(Box::new(resolve_constructor_annot(&args[0], class_name, type_vars)))
            }
            "Type" | "type" if args.len() == 1 => {
                Type::TypeType(Box::new(resolve_constructor_annot(&args[0], class_name, type_vars)))
            }
            "Callable" if args.len() == 2 => {
                let params = resolve_callable_param_annots(&args[..1], class_name, type_vars);
                let ret = resolve_constructor_annot(&args[1], class_name, type_vars);
                Type::Fun {
                    params,
                    effect: EffectRow::Empty,
                    ret: Box::new(ret),
                }
            }
            "Required" | "NotRequired" | "ReadOnly" | "Annotated" if !args.is_empty() => {
                resolve_constructor_annot(&args[0], class_name, type_vars)
            }
            "Union" => {
                let resolved: Vec<Type> = args
                    .iter()
                    .map(|arg| resolve_constructor_annot(arg, class_name, type_vars))
                    .collect();
                if resolved.len() == 2 {
                    if resolved[0] == Type::None {
                        return Type::Optional(Box::new(resolved[1].clone()));
                    }
                    if resolved[1] == Type::None {
                        return Type::Optional(Box::new(resolved[0].clone()));
                    }
                }
                Type::Union(resolved)
            }
            "Sequence" | "Iterable" | "Iterator" if args.len() == 1 => {
                let inner = resolve_constructor_annot(&args[0], class_name, type_vars);
                Type::List(Box::new(inner))
            }
            _ => Type::Record {
                name: name.clone(),
                fields: vec![(
                    "__type_args__".to_string(),
                    Type::Tuple(
                        args.iter()
                            .map(|arg| resolve_constructor_annot(arg, class_name, type_vars))
                            .collect(),
                    ),
                )],
            },
        },
        TypeAnnotKind::Union(items) => {
            let resolved: Vec<Type> = items
                .iter()
                .map(|item| resolve_constructor_annot(item, class_name, type_vars))
                .collect();
            if resolved.len() == 2 {
                if resolved[0] == Type::None {
                    return Type::Optional(Box::new(resolved[1].clone()));
                }
                if resolved[1] == Type::None {
                    return Type::Optional(Box::new(resolved[0].clone()));
                }
            }
            Type::Union(resolved)
        }
        TypeAnnotKind::Unpack(inner) => match resolve_constructor_annot(inner, class_name, type_vars) {
            Type::Tuple(items) => Type::Tuple(items),
            Type::TupleVar(inner) => Type::TupleVar(inner),
            Type::TupleShape(shape) => Type::TupleShape(shape),
            other => other,
        },
        TypeAnnotKind::TypeList(items) => Type::Tuple(
            items
                .iter()
                .map(|item| resolve_constructor_annot(item, class_name, type_vars))
                .collect(),
        ),
        TypeAnnotKind::Ellipsis => Type::Unknown,
        _ => Type::Unknown,
    }
}

fn split_top_level(input: &str, sep: char) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut found = false;
    for (idx, ch) in chars {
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

fn build_overload_meta(fun: &FunDef, type_vars: &HashMap<String, TypeVarDef>) -> OverloadSigMeta {
    let min_arity = fun.params.iter()
        .filter(|p| p.default.is_none() && !matches!(p.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs))
        .count();
    let has_varargs = fun.params.iter().any(|p| matches!(p.kind, uir::ParamKind::Args));
    let has_varkwargs = fun.params.iter().any(|p| matches!(p.kind, uir::ParamKind::Kwargs));
    let varargs_index = fun.params.iter().position(|p| matches!(p.kind, uir::ParamKind::Args));
    let max_arity = if has_varargs {
        None
    } else {
        Some(fun.params.iter().filter(|p| !matches!(p.kind, uir::ParamKind::Kwargs)).count())
    };
    let params = fun.params.iter().map(|param| OverloadParamMeta {
        name: Some(param.name.clone()),
        kind: param.kind,
        has_default: param.default.is_some(),
        annotation_unpack: matches!(param.type_annot.as_ref().map(|annot| &annot.kind), Some(TypeAnnotKind::Unpack(_))),
        paramspec_component: match param.type_annot.as_ref().map(|annot| &annot.kind) {
            Some(TypeAnnotKind::Named(name)) if name.ends_with(".args") => Some(true),
            Some(TypeAnnotKind::Named(name)) if name.ends_with(".kwargs") => Some(false),
            _ => None,
        },
        literal_bool: param.type_annot.as_ref().and_then(annot_literal_bool),
        default_bool: param.default.as_ref().and_then(expr_bool_literal),
    }).collect();
    let generator_sig = fun
        .return_type
        .as_ref()
        .and_then(|annot| build_generator_sig_meta(annot, type_vars));
    OverloadSigMeta {
        min_arity,
        max_arity,
        has_varargs,
        has_varkwargs,
        varargs_index,
        params,
        generator_sig,
        is_deprecated: false,
    }
}

fn annot_literal_bool(annot: &TypeAnnot) -> Option<bool> {
    match &annot.kind {
        TypeAnnotKind::Subscript { name, args } if name == "Literal" && args.len() == 1 => {
            match &args[0].kind {
                TypeAnnotKind::Named(name) if name == "True" => Some(true),
                TypeAnnotKind::Named(name) if name == "False" => Some(false),
                _ => None,
            }
        }
        _ => None,
    }
}

fn expr_bool_literal(expr: &Expr) -> Option<bool> {
    match expr.kind {
        ExprKind::Bool(v) => Some(v),
        _ => None,
    }
}

fn build_generator_sig_meta(
    annot: &TypeAnnot,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<GeneratorSigMeta> {
    match &annot.kind {
        TypeAnnotKind::Subscript { name, args } if name == "Generator" && args.len() == 3 => Some(GeneratorSigMeta::Sync {
            yield_ty: resolve_constructor_annot(&args[0], "", type_vars),
            send_ty: resolve_constructor_annot(&args[1], "", type_vars),
            return_ty: resolve_constructor_annot(&args[2], "", type_vars),
        }),
        TypeAnnotKind::Subscript { name, args } if name == "Iterator" || name == "Iterable" => {
            if args.len() == 1 {
                Some(GeneratorSigMeta::Sync {
                    yield_ty: resolve_constructor_annot(&args[0], "", type_vars),
                    send_ty: Type::None,
                    return_ty: Type::None,
                })
            } else {
                None
            }
        }
        TypeAnnotKind::Subscript { name, args } if name == "AsyncGenerator" && args.len() == 2 => Some(GeneratorSigMeta::Async {
            yield_ty: resolve_constructor_annot(&args[0], "", type_vars),
            send_ty: resolve_constructor_annot(&args[1], "", type_vars),
        }),
        TypeAnnotKind::Subscript { name, args } if name == "AsyncIterator" || name == "AsyncIterable" => {
            if args.len() == 1 {
                Some(GeneratorSigMeta::Async {
                    yield_ty: resolve_constructor_annot(&args[0], "", type_vars),
                    send_ty: Type::None,
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

fn extract_class_bases_and_metaclass(bases: &[Expr]) -> (Vec<String>, Option<String>) {
    let mut out = Vec::new();
    let mut metaclass_name = None;
    let mut i = 0usize;
    while i < bases.len() {
        if i + 2 < bases.len()
            && matches!(&bases[i].kind, ExprKind::Ident(name) if name == "metaclass")
            && matches!(&bases[i + 1].kind, ExprKind::Ident(eq) if eq == "=")
        {
            if let ExprKind::Ident(name) = &bases[i + 2].kind {
                metaclass_name = Some(name.clone());
                i += 3;
                continue;
            }
        }
        match &bases[i].kind {
            ExprKind::Ident(name) => out.push(name.clone()),
            ExprKind::Index { obj, .. } => {
                if let ExprKind::Ident(name) = &obj.kind {
                    out.push(name.clone());
                }
            }
            ExprKind::Call { func, .. } => {
                if let ExprKind::Ident(name) = &func.kind {
                    out.push(name.clone());
                }
            }
            _ => {}
        }
        i += 1;
    }
    (out, metaclass_name)
}

fn extract_class_base_types(
    bases: &[Expr],
    type_vars: &HashMap<String, TypeVarDef>,
) -> Vec<Type> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bases.len() {
        if i + 2 < bases.len()
            && matches!(&bases[i].kind, ExprKind::Ident(name) if name == "metaclass")
            && matches!(&bases[i + 1].kind, ExprKind::Ident(eq) if eq == "=")
        {
            i += 3;
            continue;
        }
        if let Some(base_ty) = resolve_class_base_expr(&bases[i], type_vars) {
            out.push(base_ty);
        }
        i += 1;
    }
    out
}

fn resolve_class_base_expr(
    expr: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<Type> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(resolve_base_type_name(name, type_vars)),
        ExprKind::Index { obj, index } => {
            let ExprKind::Ident(name) = &obj.kind else { return None; };
            let args = match &index.kind {
                ExprKind::Tuple(items) => items.iter()
                    .map(|item| resolve_class_base_expr(item, type_vars).unwrap_or(Type::Unknown))
                    .collect(),
                _ => vec![resolve_class_base_expr(index, type_vars).unwrap_or(Type::Unknown)],
            };
            match name.as_str() {
                "list" | "List" if args.len() == 1 => Some(Type::List(Box::new(args[0].clone()))),
                "dict" | "Dict" if args.len() == 2 => Some(Type::Dict(Box::new(args[0].clone()), Box::new(args[1].clone()))),
                "tuple" | "Tuple" if args.len() == 1 => Some(Type::TupleVar(Box::new(args[0].clone()))),
                "tuple" | "Tuple" => Some(Type::Tuple(args)),
                "set" | "Set" if args.len() == 1 => Some(Type::Set(Box::new(args[0].clone()))),
                "frozenset" | "FrozenSet" if args.len() == 1 => Some(Type::FrozenSet(Box::new(args[0].clone()))),
                "type" | "Type" if args.len() == 1 => Some(Type::TypeType(Box::new(args[0].clone()))),
                _ => Some(Type::Record {
                    name: name.clone(),
                    fields: vec![("__type_args__".to_string(), Type::Tuple(args))],
                }),
            }
        }
        ExprKind::Call { func, .. } => {
            let ExprKind::Ident(name) = &func.kind else { return None; };
            Some(Type::Record {
                name: name.clone(),
                fields: vec![],
            })
        }
        ExprKind::Str(s) => parse_constructor_type_expr(s, "", type_vars),
        _ => None,
    }
}

fn resolve_base_type_name(name: &str, type_vars: &HashMap<String, TypeVarDef>) -> Type {
    match name {
        "int" => Type::Int,
        "float" => Type::Float,
        "complex" => Type::Complex,
        "bool" => Type::Bool,
        "str" => Type::Str,
        "bytes" => Type::Bytes,
        "Any" => Type::Any,
        "None" | "NoneType" => Type::None,
        "LiteralString" => Type::LiteralString,
        "type" | "Type" => Type::TypeType(Box::new(Type::Any)),
        other => type_vars.get(other)
            .map(|tv| Type::Var(tv.id))
            .unwrap_or_else(|| Type::Record {
                name: other.to_string(),
                fields: vec![],
            }),
    }
}

fn type_params_from_generic_bases(
    bases: &[Expr],
    known_type_vars: &HashMap<String, TypeVarDef>,
    fresh: &mut DeclFresh,
) -> Vec<TypeVarDef> {
    fn builtin_typevar_def(name: &str, fresh: &mut DeclFresh) -> Option<TypeVarDef> {
        let kind = match name {
            "AnyStr" => TypeVarKind::TypeVar,
            _ => return None,
        };
        Some(TypeVarDef {
            id: fresh.fresh_type_var(),
            name: name.to_string(),
            kind,
            upper_bound: None,
            constraints: vec![],
            variance: Variance::Invariant,
            default: None,
        })
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let generic_base = bases.iter().find(|base| {
        matches!(
            &base.kind,
            ExprKind::Index { obj, .. }
                if matches!(&obj.kind, ExprKind::Ident(name) if name == "Generic")
        )
    });
    let protocol_base = bases.iter().find(|base| {
        matches!(
            &base.kind,
            ExprKind::Index { obj, .. }
                if matches!(&obj.kind, ExprKind::Ident(name) if name == "Protocol")
        )
    });
    let iter_bases: Vec<&Expr> = if let Some(protocol_base) = protocol_base {
        vec![protocol_base]
    } else if let Some(generic_base) = generic_base {
        vec![generic_base]
    } else {
        bases.iter().collect()
    };
    for base in iter_bases {
        let ExprKind::Index { obj: _, index } = &base.kind else { continue; };
        let mut names = Vec::new();
        match &index.kind {
            ExprKind::Tuple(items) => {
                for item in items {
                    match &item.kind {
                        ExprKind::Ident(tv_name) => names.push(tv_name.clone()),
                        ExprKind::Starred(inner) => {
                            if let ExprKind::Ident(tv_name) = &inner.kind {
                                names.push(tv_name.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
            ExprKind::Starred(inner) => {
                if let ExprKind::Ident(tv_name) = &inner.kind {
                    names.push(tv_name.clone());
                }
            }
            ExprKind::Ident(tv_name) => names.push(tv_name.clone()),
            _ => {}
        }
        for tv_name in names {
            if seen.insert(tv_name.clone()) {
                if let Some(tv_def) = known_type_vars.get(&tv_name) {
                    out.push(tv_def.clone());
                } else if let Some(tv_def) = builtin_typevar_def(&tv_name, fresh) {
                    out.push(tv_def);
                }
            }
        }
    }
    out
}

// ── Assignment declarations (TypeVar, TypeAlias) ──

fn collect_assign(
    decls: &mut Declarations,
    fresh: &mut DeclFresh,
    target: &Pattern,
    type_annot: Option<&TypeAnnot>,
    value: &Expr,
    stmt: &Stmt,
) {
    fn typevar_factory_name(func: &Expr) -> Option<&str> {
        match &func.kind {
            ExprKind::Ident(name) => Some(name.as_str()),
            ExprKind::Member { field, .. }
                if matches!(field.as_str(), "TypeVar" | "ParamSpec" | "TypeVarTuple") => {
                Some(field.as_str())
            }
            _ => None,
        }
    }

    fn resolve_typevar_default_expr(expr: &Expr, type_vars: &HashMap<String, TypeVarDef>) -> Option<Type> {
        match &expr.kind {
            ExprKind::List(items) | ExprKind::Tuple(items) => {
                Some(Type::Tuple(items.iter().filter_map(|item| resolve_type_expr(item, type_vars)).collect()))
            }
            ExprKind::Ellipsis => Some(Type::Unknown),
            ExprKind::Index { obj, index } => {
                if let ExprKind::Ident(name) = &obj.kind {
                    if name == "Unpack" {
                        if let Some(inner) = resolve_type_expr(index, type_vars) {
                            return Some(match inner {
                                Type::Var(id)
                                    if type_vars
                                        .values()
                                        .any(|tv| tv.id == id && matches!(tv.kind, TypeVarKind::TypeVarTuple)) =>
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
                        return None;
                    }
                }
                resolve_type_expr(expr, type_vars)
            }
            _ => resolve_type_expr(expr, type_vars),
        }
    }

    fn type_statement_params(annot: &TypeAnnot, fresh: &mut DeclFresh) -> Option<Vec<TypeVarDef>> {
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
                    (raw_name.as_str(), Some(Box::new(resolve_annot(&args[1], &HashMap::new()))))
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
                id: fresh.fresh_type_var(),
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

    fn record_alias_param_metadata(
        decls: &mut Declarations,
        name: &str,
        params: &[TypeVarDef],
    ) {
        if params.is_empty() {
            decls.specialized_aliases.insert(name.to_string());
            return;
        }
        let has_variadic = params
            .iter()
            .any(|param| matches!(param.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec));
        if !has_variadic {
            decls.generic_param_count.insert(name.to_string(), params.len());
        }
    }

    // TypeAlias detection: `X: TypeAlias = ...` or `X: __TypeStatement = ...`
    if let Some(annot) = type_annot {
        let type_stmt_params = type_statement_params(annot, fresh);
        let is_type_alias = matches!(&annot.kind, TypeAnnotKind::Named(n)
            if n == "TypeAlias" || decls.type_alias_names.contains(n.as_str()))
            || type_stmt_params.is_some();
        if is_type_alias {
            if let Pattern::Name(name, _) = target {
                decls.type_aliases.insert(name.clone());
                let alias_param_defs = type_stmt_params.unwrap_or_default();
                let alias_scope: HashMap<String, TypeVarDef> = alias_param_defs
                    .iter()
                    .cloned()
                    .map(|def| (def.name.clone(), def))
                    .collect();
                if let Some(alias_ty) = resolve_type_expr(
                    value,
                    if alias_scope.is_empty() {
                        &decls.type_vars
                    } else {
                        &alias_scope
                    },
                ) {
                    decls.type_alias_types.insert(name.clone(), alias_ty);
                }
                if alias_param_defs.is_empty() {
                    let alias_type_params = collect_expr_typevar_defs_ordered(value, &decls.type_vars);
                    if !alias_type_params.is_empty() {
                        decls.alias_type_params.insert(name.clone(), alias_type_params.clone());
                    }
                    record_alias_param_metadata(decls, name, &alias_type_params);
                } else {
                    decls.type_alias_defs.insert(name.clone());
                    decls.alias_type_params.insert(name.clone(), alias_param_defs.clone());
                    record_alias_param_metadata(decls, name, &alias_param_defs);
                }
            }
            return;
        }
    }

    // TypeVar / ParamSpec / TypeVarTuple registration:
    // `T = TypeVar('T')`, `T = TypeVar('T', bound=X)`, `P = ParamSpec('P')`
    if let Pattern::Name(name, _) = target {
        if let ExprKind::Call { func, args, kwargs } = &value.kind {
            if let Some(fn_name) = typevar_factory_name(func) {
                if matches!(fn_name, "TypeVar" | "ParamSpec" | "TypeVarTuple") {
                    let kind = match fn_name {
                        "ParamSpec" => TypeVarKind::ParamSpec,
                        "TypeVarTuple" => TypeVarKind::TypeVarTuple,
                        _ => TypeVarKind::TypeVar,
                    };
                    let tv_id = fresh.fresh_type_var();
                    let upper_bound = kwargs.iter()
                        .find(|(kw_name, _)| kw_name == "bound")
                        .and_then(|(_, expr)| resolve_type_expr(expr, &decls.type_vars))
                        .map(Box::new);
                    let constraints = if fn_name == "TypeVar" {
                        args.iter()
                            .skip(1)
                            .filter_map(|expr| resolve_type_expr(expr, &decls.type_vars))
                            .collect()
                    } else {
                        vec![]
                    };
                    let default = kwargs.iter()
                        .find(|(kw_name, _)| kw_name == "default")
                        .and_then(|(_, expr)| resolve_typevar_default_expr(expr, &decls.type_vars))
                        .map(Box::new);
                    // Parse variance kwargs
                    let is_covariant = kwargs.iter().any(|(kw, e)| kw == "covariant" && matches!(e.kind, ExprKind::Bool(true)));
                    let is_contravariant = kwargs.iter().any(|(kw, e)| kw == "contravariant" && matches!(e.kind, ExprKind::Bool(true)));
                    let variance = if is_covariant && !is_contravariant {
                        Variance::Covariant
                    } else if is_contravariant && !is_covariant {
                        Variance::Contravariant
                    } else {
                        Variance::Invariant // default: invariant (or both — error reported)
                    };
                    decls.type_vars.insert(name.clone(), TypeVarDef {
                        id: tv_id,
                        name: name.clone(),
                        kind,
                        upper_bound,
                        constraints,
                        variance,
                        default,
                    });
                    return;
                }
            }
        }
    }

    if let Pattern::Name(name, _) = target {
        if type_annot.is_none() {
            if !matches!(value.kind, ExprKind::Str(_)) {
                if let Some(alias_ty) = resolve_type_expr(value, &decls.type_vars) {
                decls.type_alias_types.insert(name.clone(), alias_ty);
                    let alias_type_params = collect_expr_typevar_defs_ordered(value, &decls.type_vars);
                    if !alias_type_params.is_empty() {
                        decls.alias_type_params.insert(name.clone(), alias_type_params.clone());
                    }
                    record_alias_param_metadata(decls, name, &alias_type_params);
                }
            }
        }
        if let Some((alias_ty, generic_arity, specialized)) =
            collect_typealiastype_assignment(value, &decls.type_vars)
        {
            decls.type_aliases.insert(name.clone());
            decls.type_alias_defs.insert(name.clone());
            decls.type_alias_types.insert(name.clone(), alias_ty);
            if let Some((_, expr)) = match &value.kind {
                ExprKind::Call { kwargs, .. } => kwargs.iter().find(|(kw, _)| kw == "type_params"),
                _ => None,
            } {
                if let ExprKind::Tuple(items) = &expr.kind {
                    let params: Vec<TypeVarDef> = items
                        .iter()
                        .filter_map(|item| match &item.kind {
                            ExprKind::Ident(param_name) => decls.type_vars.get(param_name).cloned(),
                            _ => None,
                        })
                        .collect();
                    if !params.is_empty() {
                        decls.alias_type_params.insert(name.clone(), params);
                    }
                }
            }
            if let Some(arity) = generic_arity {
                decls.generic_param_count.insert(name.clone(), arity);
            }
            if specialized {
                decls.specialized_aliases.insert(name.clone());
            }
            return;
        }
        if let Some((typedef, bases)) = collect_newtype_assignment(name, value, &decls.type_vars) {
            decls.hierarchy.push((name.clone(), bases));
            decls.type_defs.insert(name.clone(), typedef);
            return;
        }
        if let Some(class_info) = collect_typeddict_assignment(name, value, &decls.type_vars) {
            decls.hierarchy.push((name.clone(), class_info.bases.clone()));
            decls.classes.insert(name.clone(), class_info);
            return;
        }
        if let Some(class_info) = collect_namedtuple_assignment(name, value, &decls.type_vars) {
            decls.hierarchy.push((name.clone(), class_info.bases.clone()));
            decls.classes.insert(name.clone(), class_info);
            return;
        }
        if let Some(class_info) = collect_enum_assignment(name, value) {
            decls.hierarchy.push((name.clone(), class_info.bases.clone()));
            decls.classes.insert(name.clone(), class_info);
            return;
        }
    }

    let _ = (stmt, value); // not used further in pass 1
}

fn collect_expr_typevar_defs_ordered(
    expr: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Vec<TypeVarDef> {
    fn walk(
        expr: &Expr,
        type_vars: &HashMap<String, TypeVarDef>,
        seen: &mut HashSet<String>,
        out: &mut Vec<TypeVarDef>,
    ) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if let Some(def) = type_vars.get(name) {
                    if seen.insert(name.clone()) {
                        out.push(def.clone());
                    }
                }
            }
            ExprKind::Index { obj, index } => {
                walk(obj, type_vars, seen, out);
                walk(index, type_vars, seen, out);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Set(items) => {
                for item in items {
                    walk(item, type_vars, seen, out);
                }
            }
            ExprKind::Dict(items) => {
                for (k, v) in items {
                    walk(k, type_vars, seen, out);
                    walk(v, type_vars, seen, out);
                }
            }
            ExprKind::BinOp { left, right, .. } => {
                walk(left, type_vars, seen, out);
                walk(right, type_vars, seen, out);
            }
            ExprKind::Member { obj, .. }
            | ExprKind::Starred(obj)
            | ExprKind::UnaryOp { operand: obj, .. } => walk(obj, type_vars, seen, out),
            ExprKind::Call { func, args, kwargs } => {
                walk(func, type_vars, seen, out);
                for arg in args {
                    walk(arg, type_vars, seen, out);
                }
                for (_, arg) in kwargs {
                    walk(arg, type_vars, seen, out);
                }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                walk(cond, type_vars, seen, out);
                walk(then_expr, type_vars, seen, out);
                walk(else_expr, type_vars, seen, out);
            }
            ExprKind::FString(parts) => {
                for part in parts {
                    match part {
                        uir::FStringPart::Expr(expr) | uir::FStringPart::ExprWithSpec(expr, _) => {
                            walk(expr, type_vars, seen, out);
                        }
                        uir::FStringPart::Literal(_) => {}
                    }
                }
            }
            _ => {}
        }
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    walk(expr, type_vars, &mut seen, &mut out);
    out
}

fn collect_typealiastype_assignment(
    value: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<(Type, Option<usize>, bool)> {
    let ExprKind::Call { func, args, kwargs } = &value.kind else {
        return None;
    };
    if !matches!(&func.kind, ExprKind::Ident(name) if name == "TypeAliasType") {
        return None;
    }
    let body = args.get(1)?;
    let mut alias_type_vars = HashMap::new();
    let mut generic_arity = None;
    let mut has_variadic = false;
    if let Some((_, expr)) = kwargs.iter().find(|(name, _)| name == "type_params") {
        if let ExprKind::Tuple(items) = &expr.kind {
            let mut count = 0usize;
            for item in items {
                if let ExprKind::Ident(name) = &item.kind {
                    if let Some(tv) = type_vars.get(name) {
                        alias_type_vars.insert(name.clone(), tv.clone());
                        has_variadic |= matches!(tv.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec);
                        count += 1;
                    }
                }
            }
            if !has_variadic {
                generic_arity = Some(count);
            }
        }
    }
    let alias_ty = resolve_type_expr(body, &alias_type_vars)
        .or_else(|| resolve_type_expr(body, type_vars))
        .unwrap_or(Type::Unknown);
    let specialized = alias_type_vars.is_empty();
    Some((alias_ty, generic_arity, specialized))
}

fn collect_newtype_assignment(
    name: &str,
    value: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<(crate::env::TypeDef, Vec<String>)> {
    let ExprKind::Call { func, args, .. } = &value.kind else {
        return None;
    };
    let ExprKind::Ident(fn_name) = &func.kind else {
        return None;
    };
    if fn_name != "NewType" || args.len() < 2 {
        return None;
    }
    let ExprKind::Str(declared_name) = &args[0].kind else {
        return None;
    };
    if declared_name != name {
        return None;
    }
    let base_ty = resolve_type_expr(&args[1], type_vars)?;
    let bases = match &base_ty {
        Type::Int => vec!["int".to_string()],
        Type::Float => vec!["float".to_string()],
        Type::Complex => vec!["complex".to_string()],
        Type::Str => vec!["str".to_string()],
        Type::Bool => vec!["bool".to_string()],
        Type::Bytes => vec!["bytes".to_string()],
        Type::ValueObject { name, .. } => vec![name.clone()],
        Type::Record { name, .. } => vec![name.clone()],
        _ => vec![],
    };
    Some((
        crate::env::TypeDef {
            name: name.to_string(),
            type_params: vec![],
            fields: vec![crate::env::FieldDef {
                name: "value".to_string(),
                ty: base_ty.clone(),
                has_default: false,
            }],
            base_type: Some(base_ty),
        },
        bases,
    ))
}

fn collect_typeddict_assignment(
    name: &str,
    value: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<ClassInfo> {
    let ExprKind::Call { func, args, kwargs } = &value.kind else {
        return None;
    };
    let ExprKind::Ident(fn_name) = &func.kind else {
        return None;
    };
    if fn_name != "TypedDict" {
        return None;
    }

    let total = kwargs.iter()
        .find(|(kw_name, _)| kw_name == "total")
        .and_then(|(_, expr)| match &expr.kind {
            ExprKind::Bool(v) => Some(*v),
            _ => None,
        })
        .unwrap_or(true);
    let closed = kwargs.iter()
        .find(|(kw_name, _)| kw_name == "closed")
        .and_then(|(_, expr)| match &expr.kind {
            ExprKind::Bool(v) => Some(*v),
            _ => None,
        });
    let extra_items = kwargs.iter()
        .find(|(kw_name, _)| kw_name == "extra_items")
        .and_then(|(_, expr)| resolve_type_expr(expr, type_vars));
    let extra_items_readonly = kwargs.iter()
        .find(|(kw_name, _)| kw_name == "extra_items")
        .is_some_and(|(_, expr)| typed_dict_expr_contains_readonly(expr));

    let mut fields = HashMap::new();
    let mut field_order = Vec::new();
    if let Some(fields_expr) = args.get(1) {
        let ExprKind::Dict(items) = &fields_expr.kind else {
            return None;
        };

        for (key, value) in items {
            let ExprKind::Str(field_name) = &key.kind else { return None; };
            let field_ty = resolve_type_expr(value, type_vars)?;
            let is_required = typed_dict_expr_required(value, total);
            let is_readonly = typed_dict_expr_contains_readonly(value);
            field_order.push(field_name.clone());
            fields.insert(field_name.clone(), MemberInfo {
                ty: field_ty,
                assignment_ty: None,
                declared_type_name: None,
                contains_self_type: false,
                contains_self_return_type: false,
                is_deprecated: false,
                setter_is_deprecated: false,
                is_classvar: false,
                is_required,
                is_readonly,
                is_kw_only: false,
                is_initvar: false,
                is_final: false,
                is_property: false,
                has_setter: false,
                is_static: false,
                is_classmethod: false,
                is_abstract: false,
                has_default: !is_required,
                include_in_init: false,
                init_alias: None,
                defined_in: name.to_string(),
            });
        }
    } else if !kwargs.iter().any(|(kw_name, _)| {
        !matches!(kw_name.as_str(), "total" | "closed" | "extra_items")
    }) {
        return None;
    }

    Some(ClassInfo {
        name: name.to_string(),
        type_params: vec![],
        bases: vec!["TypedDict".to_string()],
        base_types: vec![],
        metaclass_name: None,
        fields,
        field_order,
        methods: HashMap::new(),
        mro: vec![name.to_string()],
        is_protocol: false,
        is_runtime_checkable: false,
        is_abstract: false,
        is_final: false,
        is_typeddict: true,
        typeddict_total: total,
        typeddict_closed: closed,
        typeddict_extra_items: extra_items,
        typeddict_extra_items_readonly: extra_items_readonly,
        is_enum: false,
        is_dataclass: false,
        dataclass_init: true,
        dataclass_match_args: false,
        dataclass_has_explicit_match_args: false,
        dataclass_eq: false,
        dataclass_order: false,
        dataclass_unsafe_hash: false,
        dataclass_frozen: false,
        dataclass_slots: false,
        dataclass_transform_generated: false,
        slots: None,
        dataclass_simple_ctor: false,
        has_explicit_init: false,
        explicit_init_self_type: None,
        explicit_init_param_names: vec![],
        explicit_init_params: vec![],
        explicit_init_param_kinds: vec![],
        explicit_init_param_has_default: vec![],
        explicit_init_min_arity: 0,
        explicit_init_has_varargs: false,
        explicit_init_has_varkwargs: false,
        has_explicit_new: false,
        explicit_new_cls_type: None,
        explicit_new_param_names: vec![],
        explicit_new_params: vec![],
        explicit_new_param_kinds: vec![],
        explicit_new_param_has_default: vec![],
        explicit_new_min_arity: 0,
        explicit_new_has_varargs: false,
        explicit_new_has_varkwargs: false,
        explicit_new_return: None,
        explicit_new_returns_instance: true,
        has_explicit_call: false,
        explicit_call_cls_type: None,
        explicit_call_param_names: vec![],
        explicit_call_params: vec![],
        explicit_call_param_kinds: vec![],
        explicit_call_param_has_default: vec![],
        explicit_call_min_arity: 0,
        explicit_call_has_varargs: false,
        explicit_call_has_varkwargs: false,
        explicit_call_return: None,
        explicit_call_returns_instance: true,
        is_namedtuple: false,
    })
}

fn typed_dict_expr_required(expr: &Expr, default_total: bool) -> bool {
    match &expr.kind {
        ExprKind::Index { obj, index } => {
            let ExprKind::Ident(name) = &obj.kind else { return default_total; };
            if name == "Required" {
                true
            } else if name == "NotRequired" {
                false
            } else if name == "Annotated" {
                typed_dict_expr_required(index, default_total)
            } else if name == "ReadOnly" {
                typed_dict_expr_required(index, default_total)
            } else {
                default_total
            }
        }
        _ => default_total,
    }
}

fn typed_dict_expr_contains_readonly(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Ident(name) => name == "ReadOnly",
        ExprKind::Index { obj, index } => {
            matches!(&obj.kind, ExprKind::Ident(name) if name == "ReadOnly")
                || typed_dict_expr_contains_readonly(obj)
                || typed_dict_expr_contains_readonly(index)
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => items.iter().any(typed_dict_expr_contains_readonly),
        ExprKind::Member { obj, .. } => typed_dict_expr_contains_readonly(obj),
        ExprKind::BinOp { left, right, .. } => {
            typed_dict_expr_contains_readonly(left) || typed_dict_expr_contains_readonly(right)
        }
        _ => false,
    }
}

fn collect_namedtuple_assignment(
    name: &str,
    value: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<ClassInfo> {
    let ExprKind::Call { func, args, kwargs } = &value.kind else {
        return None;
    };
    let callee = match &func.kind {
        ExprKind::Ident(fn_name) => fn_name.as_str(),
        _ => return None,
    };
    let field_types = match callee {
        "namedtuple" => {
            let fields_expr = args.get(1)?;
            let rename = kwargs.iter()
                .find(|(kw_name, _)| kw_name == "rename")
                .is_some_and(|(_, expr)| matches!(expr.kind, ExprKind::Bool(true)));
            let field_names = normalize_namedtuple_field_names(parse_namedtuple_field_names(fields_expr)?, rename);
            let defaults = kwargs.iter()
                .find(|(kw_name, _)| kw_name == "defaults")
                .and_then(|(_, expr)| parse_namedtuple_defaults(expr))
                .unwrap_or(0);
            field_names.iter().enumerate().map(|(idx, field_name)| {
                let has_default = idx + defaults >= field_names.len();
                (field_name.clone(), Type::Unknown, has_default)
            }).collect()
        }
        "NamedTuple" => {
            let fields_expr = args.get(1)?;
            parse_typed_namedtuple_fields(fields_expr, type_vars)?
        }
        _ => return None,
    };

    let mut fields = HashMap::new();
    let mut field_order = Vec::new();
    for (field_name, field_ty, has_default) in field_types {
        field_order.push(field_name.clone());
        fields.insert(field_name.clone(), MemberInfo {
            ty: field_ty,
            assignment_ty: None,
            declared_type_name: None,
            contains_self_type: false,
            contains_self_return_type: false,
            is_deprecated: false,
            setter_is_deprecated: false,
            is_classvar: false,
            is_required: true,
            is_readonly: false,
            is_kw_only: false,
            is_initvar: false,
            is_final: false,
            is_property: false,
            has_setter: false,
            is_static: false,
            is_classmethod: false,
            is_abstract: false,
            has_default,
            include_in_init: true,
            init_alias: None,
            defined_in: name.to_string(),
        });
    }

    Some(ClassInfo {
        name: name.to_string(),
        type_params: vec![],
        bases: vec!["NamedTuple".to_string()],
        base_types: vec![],
        metaclass_name: None,
        fields,
        field_order,
        methods: HashMap::new(),
        mro: vec![name.to_string()],
        is_protocol: false,
        is_runtime_checkable: false,
        is_abstract: false,
        is_final: false,
        is_typeddict: false,
        typeddict_total: true,
        typeddict_closed: None,
        typeddict_extra_items: None,
        typeddict_extra_items_readonly: false,
        is_enum: false,
        is_dataclass: false,
        dataclass_init: true,
        dataclass_match_args: false,
        dataclass_has_explicit_match_args: false,
        dataclass_eq: false,
        dataclass_order: false,
        dataclass_unsafe_hash: false,
        dataclass_frozen: false,
        dataclass_slots: false,
        dataclass_transform_generated: false,
        slots: None,
        dataclass_simple_ctor: false,
        has_explicit_init: false,
        explicit_init_self_type: None,
        explicit_init_param_names: vec![],
        explicit_init_params: vec![],
        explicit_init_param_kinds: vec![],
        explicit_init_param_has_default: vec![],
        explicit_init_min_arity: 0,
        explicit_init_has_varargs: false,
        explicit_init_has_varkwargs: false,
        has_explicit_new: false,
        explicit_new_cls_type: None,
        explicit_new_param_names: vec![],
        explicit_new_params: vec![],
        explicit_new_param_kinds: vec![],
        explicit_new_param_has_default: vec![],
        explicit_new_min_arity: 0,
        explicit_new_has_varargs: false,
        explicit_new_has_varkwargs: false,
        explicit_new_return: None,
        explicit_new_returns_instance: true,
        has_explicit_call: false,
        explicit_call_cls_type: None,
        explicit_call_param_names: vec![],
        explicit_call_params: vec![],
        explicit_call_param_kinds: vec![],
        explicit_call_param_has_default: vec![],
        explicit_call_min_arity: 0,
        explicit_call_has_varargs: false,
        explicit_call_has_varkwargs: false,
        explicit_call_return: None,
        explicit_call_returns_instance: true,
        is_namedtuple: true,
    })
}

fn collect_enum_assignment(name: &str, value: &Expr) -> Option<ClassInfo> {
    let ExprKind::Call { func, args, .. } = &value.kind else {
        return None;
    };
    let callee = match &func.kind {
        ExprKind::Ident(fn_name) => fn_name.as_str(),
        _ => return None,
    };
    if !matches!(callee, "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag") {
        return None;
    }

    let declared_name = args.first().and_then(|arg| {
        if let ExprKind::Str(s) = &arg.kind { Some(s.as_str()) } else { None }
    })?;
    if declared_name != name {
        return None;
    }
    let members_expr = args.get(1)?;
    let member_names = parse_enum_member_names(members_expr)?;

    let mut fields = HashMap::new();
    let mut field_order = Vec::new();
    for member_name in member_names {
        let member_ty = Type::Record {
            name: name.to_string(),
            fields: vec![],
        };
        field_order.push(member_name.clone());
        fields.insert(
            member_name,
            MemberInfo {
                ty: member_ty,
                assignment_ty: None,
                declared_type_name: None,
                contains_self_type: false,
                contains_self_return_type: false,
                is_deprecated: false,
                setter_is_deprecated: false,
                is_classvar: true,
                is_required: true,
                is_readonly: false,
                is_kw_only: false,
                is_initvar: false,
                is_final: false,
                is_property: false,
                has_setter: false,
                is_static: false,
                is_classmethod: false,
                is_abstract: false,
                has_default: true,
                include_in_init: false,
                init_alias: None,
                defined_in: name.to_string(),
            },
        );
    }

    Some(ClassInfo {
        name: name.to_string(),
        type_params: vec![],
        bases: vec![callee.to_string()],
        base_types: vec![],
        metaclass_name: None,
        fields,
        field_order,
        methods: HashMap::new(),
        mro: vec![name.to_string()],
        is_protocol: false,
        is_runtime_checkable: false,
        is_abstract: false,
        is_final: false,
        is_typeddict: false,
        typeddict_total: true,
        typeddict_closed: None,
        typeddict_extra_items: None,
        typeddict_extra_items_readonly: false,
        is_enum: true,
        is_dataclass: false,
        dataclass_init: true,
        dataclass_match_args: false,
        dataclass_has_explicit_match_args: false,
        dataclass_eq: false,
        dataclass_order: false,
        dataclass_unsafe_hash: false,
        dataclass_frozen: false,
        dataclass_slots: false,
        dataclass_transform_generated: false,
        slots: None,
        dataclass_simple_ctor: false,
        has_explicit_init: false,
        explicit_init_self_type: None,
        explicit_init_param_names: vec![],
        explicit_init_params: vec![],
        explicit_init_param_kinds: vec![],
        explicit_init_param_has_default: vec![],
        explicit_init_min_arity: 0,
        explicit_init_has_varargs: false,
        explicit_init_has_varkwargs: false,
        has_explicit_new: false,
        explicit_new_cls_type: None,
        explicit_new_param_names: vec![],
        explicit_new_params: vec![],
        explicit_new_param_kinds: vec![],
        explicit_new_param_has_default: vec![],
        explicit_new_min_arity: 0,
        explicit_new_has_varargs: false,
        explicit_new_has_varkwargs: false,
        explicit_new_return: None,
        explicit_new_returns_instance: true,
        has_explicit_call: false,
        explicit_call_cls_type: None,
        explicit_call_param_names: vec![],
        explicit_call_params: vec![],
        explicit_call_param_kinds: vec![],
        explicit_call_param_has_default: vec![],
        explicit_call_min_arity: 0,
        explicit_call_has_varargs: false,
        explicit_call_has_varkwargs: false,
        explicit_call_return: None,
        explicit_call_returns_instance: true,
        is_namedtuple: false,
    })
}

fn parse_enum_member_names(expr: &Expr) -> Option<Vec<String>> {
    match &expr.kind {
        ExprKind::Str(spec) => Some(spec
            .split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(|part| part.trim().to_string())
            .collect()),
        ExprKind::List(items) | ExprKind::Tuple(items) => {
            let mut out = Vec::new();
            for item in items {
                match &item.kind {
                    ExprKind::Str(name) => out.push(name.clone()),
                    ExprKind::Tuple(parts) if parts.len() == 2 => {
                        let ExprKind::Str(name) = &parts[0].kind else {
                            return None;
                        };
                        out.push(name.clone());
                    }
                    _ => return None,
                }
            }
            Some(out)
        }
        ExprKind::Dict(items) => {
            let mut out = Vec::new();
            for (key, _) in items {
                let ExprKind::Str(name) = &key.kind else {
                    return None;
                };
                out.push(name.clone());
            }
            Some(out)
        }
        _ => None,
    }
}

fn parse_namedtuple_field_names(expr: &Expr) -> Option<Vec<String>> {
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

fn enum_member_value_type(
    expr: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
    next_auto_value: &mut i64,
) -> Type {
    match &expr.kind {
        ExprKind::Call { func, args, kwargs } if args.is_empty() && kwargs.is_empty() => {
            if matches!(&func.kind, ExprKind::Ident(name) if name == "auto") {
                *next_auto_value += 1;
                return Type::Int;
            }
            infer_decl_expr_type(expr, type_vars)
        }
        ExprKind::Tuple(items) if !items.is_empty() => infer_decl_expr_type(&items[0], type_vars),
        _ => infer_decl_expr_type(expr, type_vars),
    }
}

fn enum_member_wrapper_value<'a>(expr: &'a Expr, wrapper: &str) -> Option<&'a Expr> {
    let ExprKind::Call { func, args, kwargs } = &expr.kind else {
        return None;
    };
    if !kwargs.is_empty() || args.len() != 1 {
        return None;
    }
    match &func.kind {
        ExprKind::Ident(name) if name == wrapper => Some(&args[0]),
        _ => None,
    }
}

fn parse_enum_ignore_names(expr: &Expr) -> Option<Vec<String>> {
    match &expr.kind {
        ExprKind::Str(s) => Some(
            s.split_whitespace()
                .filter(|name| !name.is_empty())
                .map(|name| name.to_string())
                .collect(),
        ),
        ExprKind::List(items) | ExprKind::Tuple(items) => {
            let mut out = Vec::new();
            for item in items {
                let ExprKind::Str(s) = &item.kind else {
                    return None;
                };
                out.push(s.clone());
            }
            Some(out)
        }
        _ => None,
    }
}

fn parse_namedtuple_defaults(expr: &Expr) -> Option<usize> {
    match &expr.kind {
        ExprKind::Tuple(items) | ExprKind::List(items) => Some(items.len()),
        _ => None,
    }
}

fn normalize_namedtuple_field_names(mut names: Vec<String>, rename: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    for (idx, name) in names.iter_mut().enumerate() {
        let invalid = !is_valid_namedtuple_field_name(name) || seen.contains(name);
        if invalid && rename {
            *name = format!("_{idx}");
        }
        seen.insert(name.clone());
    }
    names
}

fn is_valid_namedtuple_field_name(name: &str) -> bool {
    if name.starts_with('_') || name.is_empty() {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false; };
    if !(first == '_' || first.is_ascii_alphabetic()) {
        return false;
    }
    if !chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric()) {
        return false;
    }
    !matches!(
        name,
        "False" | "None" | "True" | "and" | "as" | "assert" | "async" | "await" | "break"
            | "class" | "continue" | "def" | "del" | "elif" | "else" | "except"
            | "finally" | "for" | "from" | "global" | "if" | "import" | "in" | "is"
            | "lambda" | "nonlocal" | "not" | "or" | "pass" | "raise" | "return"
            | "try" | "while" | "with" | "yield" | "match" | "case"
    )
}

fn parse_typed_namedtuple_fields(
    expr: &Expr,
    type_vars: &HashMap<String, TypeVarDef>,
) -> Option<Vec<(String, Type, bool)>> {
    let items = match &expr.kind {
        ExprKind::List(items) | ExprKind::Tuple(items) => items,
        _ => return None,
    };
    items.iter().map(|item| {
        let ExprKind::Tuple(parts) = &item.kind else { return None; };
        if parts.len() != 2 {
            return None;
        }
        let ExprKind::Str(field_name) = &parts[0].kind else { return None; };
        let field_ty = resolve_type_expr(&parts[1], type_vars)?;
        Some((field_name.clone(), field_ty, false))
    }).collect()
}

pub(crate) fn resolve_type_expr(expr: &Expr, type_vars: &HashMap<String, TypeVarDef>) -> Option<Type> {
    fn resolve_literal_expr_arg(expr: &Expr) -> Option<Type> {
        match &expr.kind {
            ExprKind::Int(value) => Some(Type::Literal(LiteralValue::Int(*value))),
            ExprKind::Bool(value) => Some(Type::Literal(LiteralValue::Bool(*value))),
            ExprKind::Str(value) => Some(Type::Literal(LiteralValue::Str(value.clone()))),
            ExprKind::None => Some(Type::Literal(LiteralValue::None)),
            _ => None,
        }
    }

    fn resolve_literal_expr_args(expr: &Expr) -> Option<Type> {
        let items: Vec<&Expr> = match &expr.kind {
            ExprKind::Tuple(items) => items.iter().collect(),
            _ => vec![expr],
        };
        let resolved: Option<Vec<Type>> = items.into_iter().map(resolve_literal_expr_arg).collect();
        let resolved = resolved?;
        match resolved.as_slice() {
            [] => None,
            [single] => Some(single.clone()),
            _ => Some(Type::Union(resolved)),
        }
    }

    fn normalize_tuple_expr_type(prefix: Vec<Type>, middle: Option<TupleMiddle>, suffix: Vec<Type>) -> Type {
        match middle {
            None => {
                let mut items = prefix;
                items.extend(suffix);
                Type::Tuple(items)
            }
            Some(TupleMiddle::Unbounded(inner)) if prefix.is_empty() && suffix.is_empty() => {
                Type::TupleVar(inner)
            }
            Some(middle) => Type::TupleShape(TupleShape { prefix, middle: Some(middle), suffix }),
        }
    }

    fn resolve_tuple_expr(index: &Expr, type_vars: &HashMap<String, TypeVarDef>) -> Type {
        let args: Vec<&Expr> = match &index.kind {
            ExprKind::Tuple(items) => items.iter().collect(),
            _ => vec![index],
        };
        if args.len() == 1 && matches!(args[0].kind, ExprKind::Tuple(ref items) if items.is_empty()) {
            return Type::Tuple(Vec::new());
        }

        let mut prefix = Vec::new();
        let mut suffix = Vec::new();
        let mut middle: Option<TupleMiddle> = None;
        let mut idx = 0usize;

        while idx < args.len() {
            let arg = args[idx];
            match &arg.kind {
                ExprKind::Ellipsis => {
                    idx += 1;
                }
                ExprKind::Starred(inner) => {
                    match resolve_type_expr(inner, type_vars).unwrap_or(Type::Unknown) {
                        Type::Tuple(items) => {
                            if middle.is_some() {
                                suffix.extend(items);
                            } else {
                                prefix.extend(items);
                            }
                        }
                        Type::TupleVar(inner_ty) => {
                            if middle.is_none() {
                                middle = Some(TupleMiddle::Unbounded(inner_ty));
                            }
                        }
                        Type::TupleShape(shape) => {
                            if middle.is_some() {
                                suffix.extend(shape.prefix);
                                suffix.extend(shape.suffix);
                            } else {
                                prefix.extend(shape.prefix);
                                middle = shape.middle;
                                suffix.extend(shape.suffix);
                            }
                        }
                        Type::Var(id)
                            if type_vars
                                .values()
                                .any(|tv| tv.id == id && matches!(tv.kind, TypeVarKind::TypeVarTuple)) =>
                        {
                            if middle.is_none() {
                                middle = Some(TupleMiddle::TypeVarTuple(id));
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                _ if idx + 1 < args.len() && matches!(args[idx + 1].kind, ExprKind::Ellipsis) => {
                    if middle.is_none() && idx == 0 && idx + 2 == args.len() {
                        middle = Some(TupleMiddle::Unbounded(Box::new(
                            resolve_type_expr(arg, type_vars).unwrap_or(Type::Unknown),
                        )));
                    }
                    idx += 2;
                }
                _ => {
                    let item = resolve_type_expr(arg, type_vars).unwrap_or(Type::Unknown);
                    if middle.is_some() {
                        suffix.push(item);
                    } else {
                        prefix.push(item);
                    }
                    idx += 1;
                }
            }
        }

        normalize_tuple_expr_type(prefix, middle, suffix)
    }

    fn resolve_callable_params_expr(
        expr: &Expr,
        type_vars: &HashMap<String, TypeVarDef>,
    ) -> Vec<Type> {
        match &expr.kind {
            ExprKind::Ellipsis | ExprKind::None => vec![Type::Unknown],
            ExprKind::Tuple(items) => items.iter()
                .map(|item| resolve_type_expr(item, type_vars).unwrap_or(Type::Unknown))
                .collect(),
            ExprKind::Index { obj, index }
                if matches!(&obj.kind, ExprKind::Ident(name) if name == "Concatenate") =>
            {
                match &index.kind {
                    ExprKind::Tuple(items) => items.iter()
                        .map(|item| resolve_type_expr(item, type_vars).unwrap_or(Type::Unknown))
                        .collect(),
                    _ => vec![resolve_type_expr(index, type_vars).unwrap_or(Type::Unknown)],
                }
            }
            _ => vec![resolve_type_expr(expr, type_vars).unwrap_or(Type::Unknown)],
        }
    }

    match &expr.kind {
        ExprKind::Ident(name) => Some(resolve_base_type_name(name, type_vars)),
        ExprKind::Index { obj, index } => {
            let ExprKind::Ident(name) = &obj.kind else { return None; };
            if matches!(name.as_str(), "Required" | "NotRequired" | "ReadOnly") {
                return resolve_type_expr(index, type_vars);
            }
            if name == "Annotated" {
                return match &index.kind {
                    ExprKind::Tuple(items) => items.first().and_then(|item| resolve_type_expr(item, type_vars)),
                    _ => resolve_type_expr(index, type_vars),
                };
            }
            if name == "Optional" {
                let inner = resolve_type_expr(index, type_vars).unwrap_or(Type::Unknown);
                return Some(Type::Optional(Box::new(inner)));
            }
            if name == "Union" {
                let ExprKind::Tuple(items) = &index.kind else { return Some(Type::Unknown); };
                let resolved: Vec<Type> = items
                    .iter()
                    .map(|item| resolve_type_expr(item, type_vars).unwrap_or(Type::Unknown))
                    .collect();
                if resolved.len() == 2 {
                    if resolved[0] == Type::None {
                        return Some(Type::Optional(Box::new(resolved[1].clone())));
                    }
                    if resolved[1] == Type::None {
                        return Some(Type::Optional(Box::new(resolved[0].clone())));
                    }
                }
                return Some(Type::Union(resolved));
            }
            if name == "Callable" {
                let ExprKind::Tuple(items) = &index.kind else { return Some(Type::Unknown); };
                if items.len() != 2 {
                    return Some(Type::Unknown);
                }
                let params = resolve_callable_params_expr(&items[0], type_vars);
                let ret = resolve_type_expr(&items[1], type_vars).unwrap_or(Type::Unknown);
                return Some(Type::Fun {
                    params,
                    effect: EffectRow::Empty,
                    ret: Box::new(ret),
                });
            }
            if name == "Literal" {
                return resolve_literal_expr_args(index);
            }
            if matches!(name.as_str(), "tuple" | "Tuple") {
                return Some(resolve_tuple_expr(index, type_vars));
            }
            let args = match &index.kind {
                ExprKind::Tuple(items) => items.iter()
                    .map(|item| resolve_type_expr(item, type_vars).unwrap_or(Type::Unknown))
                    .collect(),
                _ => vec![resolve_type_expr(index, type_vars).unwrap_or(Type::Unknown)],
            };
            Some(match name.as_str() {
                "list" | "List" if args.len() == 1 => Type::List(Box::new(args[0].clone())),
                "dict" | "Dict" if args.len() == 2 => Type::Dict(Box::new(args[0].clone()), Box::new(args[1].clone())),
                "set" | "Set" if args.len() == 1 => Type::Set(Box::new(args[0].clone())),
                "frozenset" | "FrozenSet" if args.len() == 1 => Type::FrozenSet(Box::new(args[0].clone())),
                "Mapping" | "MutableMapping" if args.len() == 2 => {
                    Type::Mapping(Box::new(args[0].clone()), Box::new(args[1].clone()))
                }
                "type" | "Type" if args.len() == 1 => Type::TypeType(Box::new(args[0].clone())),
                _ => Type::Record {
                    name: name.clone(),
                    fields: vec![("__type_args__".to_string(), Type::Tuple(args))],
                },
            })
        }
        ExprKind::BinOp { op: BinOp::BitOr, left, right } => {
            Some(Type::Union(vec![
                resolve_type_expr(left, type_vars).unwrap_or(Type::Unknown),
                resolve_type_expr(right, type_vars).unwrap_or(Type::Unknown),
            ]))
        }
        ExprKind::None => Some(Type::None),
        ExprKind::Ellipsis => Some(Type::Unknown),
        ExprKind::Str(s) => parse_constructor_type_expr(s, "", type_vars),
        _ => None,
    }
}

// ── Import declarations ──

fn collect_import(decls: &mut Declarations, import: &uir::Import) {
    match &import.kind {
        uir::ImportKind::From { path, names } => {
            let module = path.join(".");
            for (name, alias) in names {
                let bind_name = alias.as_ref().unwrap_or(name).clone();
                // Track TypeAlias aliases
                if name == "TypeAlias" {
                    decls.type_alias_names.insert(bind_name.clone());
                } else if name == "ClassVar" {
                    decls.classvar_names.insert(bind_name.clone());
                }
                decls.imports.insert(bind_name, Type::Unknown);
                decls
                    .annotation_runtime_imports
                    .insert(alias.as_ref().unwrap_or(name).clone(), (true, import.span));
            }
            let _ = module;
        }
        uir::ImportKind::Module { path, alias } => {
            let bind_name = alias.as_ref().unwrap_or(&path[0]).clone();
            decls.imports.insert(bind_name, Type::Unknown);
            decls
                .annotation_runtime_imports
                .insert(alias.as_ref().unwrap_or(&path[0]).clone(), (false, import.span));
        }
        uir::ImportKind::Star { .. } => {
            // Wildcard imports — can't resolve, ignore
        }
    }
}

// ── Annotation resolution (simplified, no unification) ──

/// Resolve a type annotation to a Type without performing inference.
/// Unknown names become Type::Unknown (will be resolved in Pass 2).
fn resolve_annot(annot: &TypeAnnot, type_vars: &HashMap<String, TypeVarDef>) -> Type {
    fn annot_uses_decl_type_params(annot: &TypeAnnot, type_vars: &HashMap<String, TypeVarDef>) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => type_vars.contains_key(name),
            TypeAnnotKind::Subscript { args, .. } => args.iter().any(|arg| annot_uses_decl_type_params(arg, type_vars)),
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                items.iter().any(|item| annot_uses_decl_type_params(item, type_vars))
            }
            TypeAnnotKind::Unpack(inner) => annot_uses_decl_type_params(inner, type_vars),
            TypeAnnotKind::Callable { params, ret, .. } => {
                params.iter().any(|param| annot_uses_decl_type_params(param, type_vars))
                    || annot_uses_decl_type_params(ret, type_vars)
            }
            TypeAnnotKind::NatBinOp { left, right, .. } => {
                annot_uses_decl_type_params(left, type_vars)
                    || annot_uses_decl_type_params(right, type_vars)
            }
            _ => false,
        }
    }

    fn normalize_tuple_type(prefix: Vec<Type>, middle: Option<TupleMiddle>, suffix: Vec<Type>) -> Type {
        match middle {
            None => {
                let mut items = prefix;
                items.extend(suffix);
                Type::Tuple(items)
            }
            Some(TupleMiddle::Unbounded(inner)) if prefix.is_empty() && suffix.is_empty() => {
                Type::TupleVar(inner)
            }
            Some(middle) => Type::TupleShape(TupleShape { prefix, middle: Some(middle), suffix }),
        }
    }

    fn resolve_tuple_annot(args: &[TypeAnnot], type_vars: &HashMap<String, TypeVarDef>) -> Type {
        if args.len() == 1 && matches!(args[0].kind, TypeAnnotKind::TypeList(ref items) if items.is_empty()) {
            return Type::Tuple(Vec::new());
        }
        let mut prefix = Vec::new();
        let mut suffix = Vec::new();
        let mut middle: Option<TupleMiddle> = None;
        let mut idx = 0usize;
        while idx < args.len() {
            let arg = &args[idx];
            match &arg.kind {
                TypeAnnotKind::Ellipsis => {
                    idx += 1;
                }
                TypeAnnotKind::Unpack(inner) => {
                    match resolve_annot(inner, type_vars) {
                        Type::Tuple(items) => {
                            if middle.is_some() {
                                suffix.extend(items);
                            } else {
                                prefix.extend(items);
                            }
                        }
                        Type::TupleVar(inner_ty) => {
                            if middle.is_none() {
                                middle = Some(TupleMiddle::Unbounded(inner_ty));
                            }
                        }
                        Type::TupleShape(shape) => {
                            prefix.extend(shape.prefix);
                            if middle.is_none() {
                                middle = shape.middle;
                            }
                            suffix.extend(shape.suffix);
                        }
                        Type::Var(id)
                            if type_vars.values().any(|tv| tv.id == id && matches!(tv.kind, TypeVarKind::TypeVarTuple)) =>
                        {
                            if middle.is_none() {
                                middle = Some(TupleMiddle::TypeVarTuple(id));
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                _ if idx + 1 < args.len() && matches!(args[idx + 1].kind, TypeAnnotKind::Ellipsis) => {
                    if middle.is_none() && idx == 0 && idx + 2 == args.len() {
                        middle = Some(TupleMiddle::Unbounded(Box::new(resolve_annot(arg, type_vars))));
                    }
                    idx += 2;
                }
                _ => {
                    let item = resolve_annot(arg, type_vars);
                    if middle.is_some() {
                        suffix.push(item);
                    } else {
                        prefix.push(item);
                    }
                    idx += 1;
                }
            }
        }
        normalize_tuple_type(prefix, middle, suffix)
    }

    fn resolve_specialization_arg(arg: &TypeAnnot, type_vars: &HashMap<String, TypeVarDef>) -> Type {
        match &arg.kind {
            TypeAnnotKind::Unpack(inner) => match resolve_annot(inner, type_vars) {
                Type::Var(id)
                    if type_vars.values().any(|tv| tv.id == id && matches!(tv.kind, TypeVarKind::TypeVarTuple)) =>
                {
                    Type::TupleShape(TupleShape {
                        prefix: vec![],
                        middle: Some(TupleMiddle::TypeVarTuple(id)),
                        suffix: vec![],
                    })
                }
                Type::Tuple(items) => Type::Tuple(items),
                Type::TupleVar(inner) => Type::TupleVar(inner),
                Type::TupleShape(shape) => Type::TupleShape(shape),
                _ => Type::Unknown,
            },
            _ => resolve_annot(arg, type_vars),
        }
    }

    fn resolve_callable_params(
        params: &[TypeAnnot],
        type_vars: &HashMap<String, TypeVarDef>,
    ) -> Vec<Type> {
        if params.len() == 1 {
            match &params[0].kind {
                TypeAnnotKind::TypeList(items) => {
                    return items.iter().map(|item| resolve_annot(item, type_vars)).collect();
                }
                TypeAnnotKind::Unknown => return vec![Type::Unknown],
                TypeAnnotKind::Subscript { name, args } if name == "Concatenate" && !args.is_empty() => {
                    let mut resolved = Vec::new();
                    for arg in args {
                        match &arg.kind {
                            TypeAnnotKind::Unknown => resolved.push(Type::Unknown),
                            _ => resolved.push(resolve_annot(arg, type_vars)),
                        }
                    }
                    return resolved;
                }
                _ => {}
            }
        }
        params.iter().map(|p| resolve_annot(p, type_vars)).collect()
    }

    match &annot.kind {
        TypeAnnotKind::Named(name) => match name.as_str() {
            "int" => Type::Int,
            "float" => Type::Float,
            "complex" => Type::Complex,
            "bool" => Type::Bool,
            "str" => Type::Str,
            "slice" => Type::Record { name: "slice".to_string(), fields: vec![] },
            "None" | "NoneType" => Type::None,
            "bytes" => Type::Bytes,
            "Any" => Type::Any,
            "Never" | "NoReturn" => Type::Never,
            "LiteralString" => Type::LiteralString,
            "object" => Type::Record { name: "object".to_string(), fields: vec![] },
            other => {
                // Registered TypeVar
                if let Some(tv_def) = type_vars.get(other) {
                    Type::Var(tv_def.id)
                }
                // Single lowercase letter → type variable (convention)
                else if other.len() == 1 && other.chars().next().unwrap().is_lowercase() {
                    Type::Unknown // will be resolved as fresh Var in pass 2
                } else {
                    Type::Unknown
                }
            }
        },

        TypeAnnotKind::StringExpr(text) => parse_constructor_type_expr(text, "", type_vars).unwrap_or(Type::Unknown),

        TypeAnnotKind::Subscript { name, args } => {
            match name.as_str() {
                "list" | "List" if args.len() == 1 => {
                    let inner = resolve_annot(&args[0], type_vars);
                    Type::List(Box::new(inner))
                }
                "dict" | "Dict" if args.len() == 2 => {
                    let k = resolve_annot(&args[0], type_vars);
                    let v = resolve_annot(&args[1], type_vars);
                    Type::Dict(Box::new(k), Box::new(v))
                }
                "tuple" | "Tuple" => resolve_tuple_annot(args, type_vars),
                "Optional" if args.len() == 1 => {
                    let inner = resolve_annot(&args[0], type_vars);
                    Type::Optional(Box::new(inner))
                }
                "set" | "Set" if args.len() == 1 => {
                    let inner = resolve_annot(&args[0], type_vars);
                    Type::Set(Box::new(inner))
                }
                "frozenset" | "FrozenSet" if args.len() == 1 => {
                    let inner = resolve_annot(&args[0], type_vars);
                    Type::FrozenSet(Box::new(inner))
                }
                "Final" | "ClassVar" if args.len() == 1 => {
                    // Unwrap: Final[X] / ClassVar[X] -> X
                    resolve_annot(&args[0], type_vars)
                }
                "Required" | "NotRequired" | "ReadOnly" if args.len() == 1 => {
                    resolve_annot(&args[0], type_vars)
                }
                "Annotated" if !args.is_empty() => {
                    resolve_annot(&args[0], type_vars)
                }
                "Union" => {
                    let resolved: Vec<Type> = args.iter()
                        .map(|a| resolve_annot(a, type_vars))
                        .collect();
                    // Union[X, None] -> Optional[X]
                    if resolved.len() == 2 {
                        if resolved[1] == Type::None {
                            return Type::Optional(Box::new(resolved[0].clone()));
                        }
                        if resolved[0] == Type::None {
                            return Type::Optional(Box::new(resolved[1].clone()));
                        }
                    }
                    Type::Union(resolved)
                }
                "Callable" if args.len() == 2 => {
                    let param_types = resolve_callable_params(&args[..1], type_vars);
                    let ret_ty = resolve_annot(&args[1], type_vars);
                    Type::Fun {
                        params: param_types,
                        effect: EffectRow::Empty,
                        ret: Box::new(ret_ty),
                    }
                }
                "Tensor" => {
                    let dims: Vec<NatType> = args.iter()
                        .map(|a| resolve_nat_annot(a))
                        .collect();
                    Type::Tensor(dims)
                }
                "Sequence" | "Iterable" | "Iterator" if args.len() == 1 => {
                    let inner = resolve_annot(&args[0], type_vars);
                    Type::List(Box::new(inner))
                }
                "TypeGuard" if args.len() == 1 => {
                    let inner = resolve_annot(&args[0], type_vars);
                    Type::TypeGuard(Box::new(inner))
                }
                "TypeIs" if args.len() == 1 => {
                    let inner = resolve_annot(&args[0], type_vars);
                    Type::TypeIs(Box::new(inner))
                }
                "Type" | "type" if args.len() == 1 => {
                    Type::TypeType(Box::new(resolve_annot(&args[0], type_vars)))
                }
                _ if args.iter().any(|arg| annot_uses_decl_type_params(arg, type_vars)) => Type::Record {
                    name: name.clone(),
                    fields: vec![(
                        "__type_args__".to_string(),
                        Type::Tuple(args.iter().map(|arg| resolve_specialization_arg(arg, type_vars)).collect()),
                    )],
                },
                _ => Type::Unknown,
            }
        }

        TypeAnnotKind::NatLit(n) => {
            Type::Tensor(vec![NatType::Lit(*n)])
        }

        TypeAnnotKind::IntLit(_) | TypeAnnotKind::Invalid => Type::Unknown,

        TypeAnnotKind::NatBinOp { op, left, right } => {
            let l = resolve_nat_annot(left);
            let r = resolve_nat_annot(right);
            let nat = match op {
                NatOp::Add => NatType::Add(Box::new(l), Box::new(r)),
                NatOp::Mul => NatType::Mul(Box::new(l), Box::new(r)),
            };
            Type::Tensor(vec![nat])
        }

        TypeAnnotKind::Union(types) => {
            if types.is_empty() {
                return Type::Unknown;
            }
            let resolved: Vec<Type> = types.iter()
                .map(|t| resolve_annot(t, type_vars))
                .collect();
            // Union[X, None] -> Optional[X]
            if resolved.len() == 2 {
                if resolved[1] == Type::None {
                    return Type::Optional(Box::new(resolved[0].clone()));
                }
                if resolved[0] == Type::None {
                    return Type::Optional(Box::new(resolved[1].clone()));
                }
            }
            Type::Union(resolved)
        }

        TypeAnnotKind::Optional(inner) => {
            let ty = resolve_annot(inner, type_vars);
            Type::Optional(Box::new(ty))
        }

        TypeAnnotKind::Callable { params, ret, .. } => {
            let param_types = resolve_callable_params(params, type_vars);
            let ret_ty = resolve_annot(ret, type_vars);
            Type::Fun {
                params: param_types,
                effect: EffectRow::Empty,
                ret: Box::new(ret_ty),
            }
        }

        TypeAnnotKind::TypeList(items) => Type::Tuple(
            items.iter().map(|item| resolve_annot(item, type_vars)).collect()
        ),

        TypeAnnotKind::Unpack(inner) => resolve_annot(inner, type_vars),
        TypeAnnotKind::Ellipsis => Type::Unknown,
        TypeAnnotKind::Unknown => Type::Unknown,
    }
}

/// Resolve a nat-level annotation (for Tensor dimensions).
fn resolve_nat_annot(annot: &TypeAnnot) -> NatType {
    match &annot.kind {
        TypeAnnotKind::NatLit(n) => NatType::Lit(*n),
        TypeAnnotKind::Named(name) => {
            // Named dimension — treat as Unknown for now
            let _ = name;
            NatType::Unknown
        }
        TypeAnnotKind::NatBinOp { op, left, right } => {
            let l = resolve_nat_annot(left);
            let r = resolve_nat_annot(right);
            match op {
                NatOp::Add => NatType::Add(Box::new(l), Box::new(r)),
                NatOp::Mul => NatType::Mul(Box::new(l), Box::new(r)),
            }
        }
        _ => NatType::Unknown,
    }
}

// ── Annotation introspection helpers ──

/// Check if a type annotation contains `Final` (at any nesting level).
fn annot_contains_final(annot: &TypeAnnot) -> bool {
    match &annot.kind {
        TypeAnnotKind::Named(n) => n == "Final",
        TypeAnnotKind::Subscript { name, args } => {
            name == "Final" || args.iter().any(|a| annot_contains_final(a))
        }
        TypeAnnotKind::Union(types) => types.iter().any(|t| annot_contains_final(t)),
        TypeAnnotKind::Optional(inner) => annot_contains_final(inner),
        _ => false,
    }
}

/// Check if a type annotation contains `ClassVar`.
fn annot_contains_classvar(annot: &TypeAnnot, classvar_names: &HashSet<String>) -> bool {
    match &annot.kind {
        TypeAnnotKind::Named(n) => classvar_names.contains(n),
        TypeAnnotKind::Subscript { name, args } => {
            classvar_names.contains(name) || args.iter().any(|a| annot_contains_classvar(a, classvar_names))
        }
        _ => false,
    }
}
