//! Type system types — used in TIR (Typed IR) and by the type checker.

use std::collections::HashMap;

// ── Type IDs ──

/// Unique ID for type variables (unification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeVarId(pub u32);

/// Unique ID for nat variables (dimension unification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NatVarId(pub u32);

/// Unique ID for effect row variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectVarId(pub u32);

/// Unique ID for a class definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClassId(pub u32);

// ── Core Type ──

/// Type representation after inference.
#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    // Primitives
    Int,
    Float,
    Complex,
    Bool,
    Str,
    None,
    Bytes,

    // Special types
    /// `typing.Any` — compatible with everything, contagious
    Any,
    /// `typing.Never` / `typing.NoReturn` — bottom type, subtype of everything
    Never,
    /// `Literal[1]`, `Literal["foo"]`, `Literal[True]`
    Literal(LiteralValue),
    /// `typing.LiteralString`
    LiteralString,
    /// `TypeGuard[T]`
    TypeGuard(Box<Type>),
    /// `TypeIs[T]`
    TypeIs(Box<Type>),

    // Containers
    /// `list[T]`
    List(Box<Type>),
    /// `dict[K, V]`
    Dict(Box<Type>, Box<Type>),
    /// `Mapping[K, V]` / `MutableMapping[K, V]`
    Mapping(Box<Type>, Box<Type>),
    /// `tuple[T1, T2, ...]` — fixed-length heterogeneous
    Tuple(Vec<Type>),
    /// `tuple[T, ...]` — variable-length homogeneous
    TupleVar(Box<Type>),
    /// `tuple[A, *tuple[T, ...], B]` or `tuple[*Ts]`
    TupleShape(TupleShape),
    /// `set[T]`
    Set(Box<Type>),
    /// `frozenset[T]`
    FrozenSet(Box<Type>),
    /// `Optional[T]` / `T | None`
    Optional(Box<Type>),
    /// `Union[A, B]` / `A | B`
    Union(Vec<Type>),

    // Functions
    /// Function type: `(params) -[effect]-> result` (dx-specific with effects)
    Fun {
        params: Vec<Type>,
        effect: EffectRow,
        ret: Box<Type>,
    },

    // Classes
    /// Record / class instance: `Point { x: float, y: float }`
    Record {
        name: String,
        fields: Vec<(String, Type)>,
    },
    /// Value object (newtype): `Meters` wrapping `float`
    ValueObject {
        name: String,
        base: Box<Type>,
    },
    /// `Type[X]` / `type[X]` — the metatype
    TypeType(Box<Type>),

    // dx-specific
    /// `Tensor[128, 784]` — parameterized by nat dimensions
    Tensor(Vec<NatType>),

    // Inference
    /// Unification variable (not yet resolved)
    Var(TypeVarId),
    /// Unknown / gradual: operations involving this are unchecked
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TupleShape {
    pub prefix: Vec<Type>,
    pub middle: Option<TupleMiddle>,
    pub suffix: Vec<Type>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TupleMiddle {
    Unbounded(Box<Type>),
    TypeVarTuple(TypeVarId),
}

// ── Literal Values ──

#[derive(Debug, Clone, PartialEq)]
pub enum LiteralValue {
    Int(i64),
    Str(String),
    Bool(bool),
    Bytes(Vec<u8>),
    None,
}

// ── TypeVar ──

/// Kind of a registered TypeVar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeVarKind {
    /// Regular TypeVar('T') — single type
    TypeVar,
    /// ParamSpec('P') — captures function signature
    ParamSpec,
    /// TypeVarTuple('Ts') — variadic (0 or more types)
    TypeVarTuple,
}

/// Variance of a type parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variance {
    Inferred,
    Covariant,
    Contravariant,
    Invariant,
}

/// Complete TypeVar definition with bounds and constraints.
#[derive(Debug, Clone)]
pub struct TypeVarDef {
    pub id: TypeVarId,
    pub name: String,
    pub kind: TypeVarKind,
    pub upper_bound: Option<Box<Type>>,
    pub constraints: Vec<Type>,
    pub variance: Variance,
    pub default: Option<Box<Type>>,
}

#[derive(Debug, Clone, Default)]
pub struct DataclassTransformInfo {
    pub kw_only_default: bool,
    pub order_default: bool,
    pub frozen_default: bool,
    pub field_specifiers: Vec<String>,
}

// ── Class Info (for Phase 1 declaration pass) ──

/// Information about a class member (field or method).
#[derive(Debug, Clone)]
pub struct MemberInfo {
    pub ty: Type,
    pub assignment_ty: Option<Type>,
    pub declared_type_name: Option<String>,
    pub contains_self_type: bool,
    pub contains_self_return_type: bool,
    pub is_deprecated: bool,
    pub setter_is_deprecated: bool,
    pub is_classvar: bool,
    pub is_required: bool,
    pub is_readonly: bool,
    pub is_kw_only: bool,
    pub is_initvar: bool,
    pub is_final: bool,
    pub is_property: bool,
    pub has_setter: bool,
    pub is_static: bool,
    pub is_classmethod: bool,
    pub is_abstract: bool,
    pub has_default: bool,
    pub include_in_init: bool,
    pub init_alias: Option<String>,
    pub defined_in: String,
}

/// Rich class representation with methods, MRO, flags.
#[derive(Debug, Clone)]
pub struct ClassInfo {
    pub name: String,
    pub type_params: Vec<TypeVarDef>,
    pub bases: Vec<String>,
    pub base_types: Vec<Type>,
    pub metaclass_name: Option<String>,
    pub fields: HashMap<String, MemberInfo>,
    pub field_order: Vec<String>,
    pub methods: HashMap<String, MemberInfo>,
    pub mro: Vec<String>,
    pub is_protocol: bool,
    pub is_runtime_checkable: bool,
    pub is_abstract: bool,
    pub is_final: bool,
    pub is_typeddict: bool,
    pub typeddict_total: bool,
    pub typeddict_closed: Option<bool>,
    pub typeddict_extra_items: Option<Type>,
    pub typeddict_extra_items_readonly: bool,
    pub is_enum: bool,
    pub is_dataclass: bool,
    pub dataclass_init: bool,
    pub dataclass_match_args: bool,
    pub dataclass_has_explicit_match_args: bool,
    pub dataclass_eq: bool,
    pub dataclass_order: bool,
    pub dataclass_unsafe_hash: bool,
    pub dataclass_frozen: bool,
    pub dataclass_slots: bool,
    pub dataclass_transform_generated: bool,
    pub slots: Option<Vec<String>>,
    pub dataclass_simple_ctor: bool,
    pub has_explicit_init: bool,
    pub explicit_init_self_type: Option<Type>,
    pub explicit_init_param_names: Vec<String>,
    pub explicit_init_params: Vec<Type>,
    pub explicit_init_param_kinds: Vec<ParamKind>,
    pub explicit_init_param_has_default: Vec<bool>,
    pub explicit_init_min_arity: usize,
    pub explicit_init_has_varargs: bool,
    pub explicit_init_has_varkwargs: bool,
    pub has_explicit_new: bool,
    pub explicit_new_cls_type: Option<Type>,
    pub explicit_new_param_names: Vec<String>,
    pub explicit_new_params: Vec<Type>,
    pub explicit_new_param_kinds: Vec<ParamKind>,
    pub explicit_new_param_has_default: Vec<bool>,
    pub explicit_new_min_arity: usize,
    pub explicit_new_has_varargs: bool,
    pub explicit_new_has_varkwargs: bool,
    pub explicit_new_return: Option<Type>,
    pub explicit_new_returns_instance: bool,
    pub has_explicit_call: bool,
    pub explicit_call_cls_type: Option<Type>,
    pub explicit_call_param_names: Vec<String>,
    pub explicit_call_params: Vec<Type>,
    pub explicit_call_param_kinds: Vec<ParamKind>,
    pub explicit_call_param_has_default: Vec<bool>,
    pub explicit_call_min_arity: usize,
    pub explicit_call_has_varargs: bool,
    pub explicit_call_has_varkwargs: bool,
    pub explicit_call_return: Option<Type>,
    pub explicit_call_returns_instance: bool,
    pub is_namedtuple: bool,
}

// ── Callable Param (for Phase 2) ──

/// Parameter kind in a Callable type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    Positional,
    PositionalOnly,
    KeywordOnly,
    Args,
    Kwargs,
}

/// Parameter in a Callable type with full info.
#[derive(Debug, Clone)]
pub struct CallableParam {
    pub name: Option<String>,
    pub ty: Type,
    pub kind: ParamKind,
    pub has_default: bool,
}

// ── Nat Type (for Tensor dimensions) ──

/// Nat type — dimension in `Tensor[m, n]`
#[derive(Debug, Clone, PartialEq)]
pub enum NatType {
    /// Literal: `128`, `784`
    Lit(u64),
    /// Variable: `m`, `n`, `inp`, `out`
    Var(NatVarId),
    /// Arithmetic: `m + n`
    Add(Box<NatType>, Box<NatType>),
    /// Arithmetic: `m * n`
    Mul(Box<NatType>, Box<NatType>),
    /// Unknown: `?` — no checking
    Unknown,
}

/// Effect row — tracks which effects a function can perform.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectRow {
    /// No effects (pure)
    Empty,
    /// Effect label + rest: `IO | rest`
    Extend {
        label: String,
        rest: Box<EffectRow>,
    },
    /// Row variable (for polymorphism)
    Var(EffectVarId),
}
