//! Substitution — maps unification variables to their resolved types.
//!
//! Instead of mutable ref cells (Kotlin approach), we use explicit substitution
//! maps indexed by variable IDs. `resolve()` follows binding chains.

use std::collections::HashMap;
use dx_ir::types::*;

/// Substitution maps for type, nat, and effect variables.
#[derive(Debug, Default)]
pub struct Subst {
    pub types: HashMap<TypeVarId, Type>,
    pub nats: HashMap<NatVarId, NatType>,
    pub effects: HashMap<EffectVarId, EffectRow>,
    /// TypeVar IDs that should not be bound (registered TypeVars — polymorphic)
    pub frozen: std::collections::HashSet<TypeVarId>,
}

impl Subst {
    pub fn new() -> Self {
        Self::default()
    }

    // ── Type resolution ──

    /// Follow binding chain to the final type.
    pub fn resolve_type(&self, ty: &Type) -> Type {
        match ty {
            Type::Var(id) => {
                if let Some(bound) = self.types.get(id) {
                    self.resolve_type(bound)
                } else {
                    ty.clone()
                }
            }
            _ => ty.clone(),
        }
    }

    /// Deep resolution — resolve all nested variables.
    pub fn deep_resolve_type(&self, ty: &Type) -> Type {
        match &self.resolve_type(ty) {
            Type::Var(id) => Type::Var(*id),
            Type::Int => Type::Int,
            Type::Float => Type::Float,
            Type::Complex => Type::Complex,
            Type::Bool => Type::Bool,
            Type::Str => Type::Str,
            Type::None => Type::None,
            Type::Bytes => Type::Bytes,
            Type::Unknown => Type::Unknown,
            Type::TypeGuard(inner) => Type::TypeGuard(Box::new(self.deep_resolve_type(inner))),
            Type::TypeIs(inner) => Type::TypeIs(Box::new(self.deep_resolve_type(inner))),
            Type::Tensor(dims) => {
                Type::Tensor(dims.iter().map(|d| self.deep_resolve_nat(d)).collect())
            }
            Type::Fun { params, effect, ret } => Type::Fun {
                params: params.iter().map(|p| self.deep_resolve_type(p)).collect(),
                effect: self.deep_resolve_effect(effect),
                ret: Box::new(self.deep_resolve_type(ret)),
            },
            Type::Record { name, fields } => Type::Record {
                name: name.clone(),
                fields: fields
                    .iter()
                    .map(|(n, t)| (n.clone(), self.deep_resolve_type(t)))
                    .collect(),
            },
            Type::ValueObject { name, base } => Type::ValueObject {
                name: name.clone(),
                base: Box::new(self.deep_resolve_type(base)),
            },
            Type::List(inner) => Type::List(Box::new(self.deep_resolve_type(inner))),
            Type::Dict(k, v) => Type::Dict(
                Box::new(self.deep_resolve_type(k)),
                Box::new(self.deep_resolve_type(v)),
            ),
            Type::Mapping(k, v) => Type::Mapping(
                Box::new(self.deep_resolve_type(k)),
                Box::new(self.deep_resolve_type(v)),
            ),
            Type::Tuple(elts) => {
                Type::Tuple(elts.iter().map(|t| self.deep_resolve_type(t)).collect())
            }
            Type::TupleShape(shape) => Type::TupleShape(TupleShape {
                prefix: shape.prefix.iter().map(|t| self.deep_resolve_type(t)).collect(),
                middle: shape.middle.as_ref().map(|middle| match middle {
                    TupleMiddle::Unbounded(inner) => {
                        TupleMiddle::Unbounded(Box::new(self.deep_resolve_type(inner)))
                    }
                    TupleMiddle::TypeVarTuple(id) => TupleMiddle::TypeVarTuple(*id),
                }),
                suffix: shape.suffix.iter().map(|t| self.deep_resolve_type(t)).collect(),
            }),
            Type::Optional(inner) => {
                Type::Optional(Box::new(self.deep_resolve_type(inner)))
            }
            Type::Union(members) => {
                Type::Union(members.iter().map(|m| self.deep_resolve_type(m)).collect())
            }
            Type::Any => Type::Any,
            Type::Never => Type::Never,
            Type::Literal(v) => Type::Literal(v.clone()),
            Type::LiteralString => Type::LiteralString,
            Type::Set(inner) => Type::Set(Box::new(self.deep_resolve_type(inner))),
            Type::FrozenSet(inner) => Type::FrozenSet(Box::new(self.deep_resolve_type(inner))),
            Type::TupleVar(inner) => Type::TupleVar(Box::new(self.deep_resolve_type(inner))),
            Type::TypeType(inner) => Type::TypeType(Box::new(self.deep_resolve_type(inner))),
        }
    }

    /// Bind a type variable (caller must do occurs check first).
    /// Frozen TypeVars (registered from TypeVar('T')) are NOT bound.
    pub fn bind_type(&mut self, id: TypeVarId, ty: Type) {
        if self.frozen.contains(&id) {
            return; // Don't bind polymorphic TypeVars
        }
        self.types.insert(id, ty);
    }

    // ── Nat resolution ──

    pub fn resolve_nat(&self, nat: &NatType) -> NatType {
        match nat {
            NatType::Var(id) => {
                if let Some(bound) = self.nats.get(id) {
                    self.resolve_nat(bound)
                } else {
                    nat.clone()
                }
            }
            _ => nat.clone(),
        }
    }

    pub fn deep_resolve_nat(&self, nat: &NatType) -> NatType {
        match &self.resolve_nat(nat) {
            NatType::Var(id) => NatType::Var(*id),
            NatType::Lit(n) => NatType::Lit(*n),
            NatType::Unknown => NatType::Unknown,
            NatType::Add(l, r) => NatType::Add(
                Box::new(self.deep_resolve_nat(l)),
                Box::new(self.deep_resolve_nat(r)),
            ),
            NatType::Mul(l, r) => NatType::Mul(
                Box::new(self.deep_resolve_nat(l)),
                Box::new(self.deep_resolve_nat(r)),
            ),
        }
    }

    pub fn bind_nat(&mut self, id: NatVarId, nat: NatType) {
        self.nats.insert(id, nat);
    }

    // ── Effect resolution ──

    pub fn resolve_effect(&self, row: &EffectRow) -> EffectRow {
        match row {
            EffectRow::Var(id) => {
                if let Some(bound) = self.effects.get(id) {
                    self.resolve_effect(bound)
                } else {
                    row.clone()
                }
            }
            _ => row.clone(),
        }
    }

    pub fn deep_resolve_effect(&self, row: &EffectRow) -> EffectRow {
        match &self.resolve_effect(row) {
            EffectRow::Empty => EffectRow::Empty,
            EffectRow::Var(id) => EffectRow::Var(*id),
            EffectRow::Extend { label, rest } => EffectRow::Extend {
                label: label.clone(),
                rest: Box::new(self.deep_resolve_effect(rest)),
            },
        }
    }

    pub fn bind_effect(&mut self, id: EffectVarId, row: EffectRow) {
        self.effects.insert(id, row);
    }

    // ── Occurs checks ──

    /// Does `id` occur anywhere inside `ty`?
    pub fn occurs_in_type(&self, id: TypeVarId, ty: &Type) -> bool {
        let resolved = self.resolve_type(ty);
        match &resolved {
            Type::Var(other) => *other == id,
            Type::Fun { params, effect, ret } => {
                params.iter().any(|p| self.occurs_in_type(id, p))
                    || self.occurs_in_type(id, ret)
                    || self.occurs_in_type_via_effect(id, effect)
            }
            Type::Tensor(_) => false, // tensors don't contain type vars
            Type::List(inner) | Type::Optional(inner)
            | Type::Set(inner) | Type::FrozenSet(inner)
            | Type::TupleVar(inner) | Type::TypeType(inner)
            | Type::TypeGuard(inner) | Type::TypeIs(inner) => self.occurs_in_type(id, inner),
            Type::Union(members) => members.iter().any(|m| self.occurs_in_type(id, m)),
            Type::Dict(k, v) | Type::Mapping(k, v) => {
                self.occurs_in_type(id, k) || self.occurs_in_type(id, v)
            }
            Type::Tuple(elts) => elts.iter().any(|t| self.occurs_in_type(id, t)),
            Type::TupleShape(shape) => {
                shape.prefix.iter().any(|t| self.occurs_in_type(id, t))
                    || shape.middle.as_ref().is_some_and(|middle| match middle {
                        TupleMiddle::Unbounded(inner) => self.occurs_in_type(id, inner),
                        TupleMiddle::TypeVarTuple(tv_id) => *tv_id == id,
                    })
                    || shape.suffix.iter().any(|t| self.occurs_in_type(id, t))
            }
            Type::Record { fields, .. } => {
                fields.iter().any(|(_, t)| self.occurs_in_type(id, t))
            }
            Type::ValueObject { base, .. } => self.occurs_in_type(id, base),
            _ => false,
        }
    }

    fn occurs_in_type_via_effect(&self, id: TypeVarId, row: &EffectRow) -> bool {
        // Effect rows don't contain type variables in our current design
        let _ = (id, row);
        false
    }

    pub fn occurs_in_nat(&self, id: NatVarId, nat: &NatType) -> bool {
        let resolved = self.resolve_nat(nat);
        match &resolved {
            NatType::Var(other) => *other == id,
            NatType::Add(l, r) | NatType::Mul(l, r) => {
                self.occurs_in_nat(id, l) || self.occurs_in_nat(id, r)
            }
            _ => false,
        }
    }

    pub fn occurs_in_effect(&self, id: EffectVarId, row: &EffectRow) -> bool {
        let resolved = self.resolve_effect(row);
        match &resolved {
            EffectRow::Var(other) => *other == id,
            EffectRow::Extend { rest, .. } => self.occurs_in_effect(id, rest),
            EffectRow::Empty => false,
        }
    }

    // ── Free variable collection ──

    /// Collect unbound type variables in a type.
    pub fn free_type_vars(&self, ty: &Type) -> Vec<TypeVarId> {
        let mut vars = Vec::new();
        self.collect_free_type_vars(ty, &mut vars);
        vars
    }

    fn collect_free_type_vars(&self, ty: &Type, out: &mut Vec<TypeVarId>) {
        let resolved = self.resolve_type(ty);
        match &resolved {
            Type::Var(id) => {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            Type::Fun { params, ret, .. } => {
                for p in params {
                    self.collect_free_type_vars(p, out);
                }
                self.collect_free_type_vars(ret, out);
            }
            Type::List(inner) | Type::Optional(inner)
            | Type::Set(inner) | Type::FrozenSet(inner)
            | Type::TupleVar(inner) | Type::TypeType(inner)
            | Type::TypeGuard(inner) | Type::TypeIs(inner) => {
                self.collect_free_type_vars(inner, out);
            }
            Type::Dict(k, v) | Type::Mapping(k, v) => {
                self.collect_free_type_vars(k, out);
                self.collect_free_type_vars(v, out);
            }
            Type::Tuple(elts) => {
                for t in elts {
                    self.collect_free_type_vars(t, out);
                }
            }
            Type::TupleShape(shape) => {
                for t in &shape.prefix {
                    self.collect_free_type_vars(t, out);
                }
                if let Some(middle) = &shape.middle {
                    match middle {
                        TupleMiddle::Unbounded(inner) => self.collect_free_type_vars(inner, out),
                        TupleMiddle::TypeVarTuple(id) => {
                            if !out.contains(id) {
                                out.push(*id);
                            }
                        }
                    }
                }
                for t in &shape.suffix {
                    self.collect_free_type_vars(t, out);
                }
            }
            Type::Record { fields, .. } => {
                for (_, t) in fields {
                    self.collect_free_type_vars(t, out);
                }
            }
            Type::ValueObject { base, .. } => {
                self.collect_free_type_vars(base, out);
            }
            Type::Union(members) => {
                for m in members {
                    self.collect_free_type_vars(m, out);
                }
            }
            _ => {}
        }
    }

    /// Collect unbound nat variables in a type.
    pub fn free_nat_vars(&self, ty: &Type) -> Vec<NatVarId> {
        let mut vars = Vec::new();
        self.collect_free_nat_vars(ty, &mut vars);
        vars
    }

    fn collect_free_nat_vars(&self, ty: &Type, out: &mut Vec<NatVarId>) {
        let resolved = self.resolve_type(ty);
        match &resolved {
            Type::Tensor(dims) => {
                for d in dims {
                    self.collect_free_nat_vars_in_nat(d, out);
                }
            }
            Type::Fun { params, ret, .. } => {
                for p in params {
                    self.collect_free_nat_vars(p, out);
                }
                self.collect_free_nat_vars(ret, out);
            }
            Type::List(inner) | Type::Optional(inner)
            | Type::Set(inner) | Type::FrozenSet(inner)
            | Type::TupleVar(inner) | Type::TypeType(inner)
            | Type::TypeGuard(inner) | Type::TypeIs(inner) => {
                self.collect_free_nat_vars(inner, out);
            }
            Type::TupleShape(shape) => {
                for t in &shape.prefix {
                    self.collect_free_nat_vars(t, out);
                }
                if let Some(middle) = &shape.middle {
                    if let TupleMiddle::Unbounded(inner) = middle {
                        self.collect_free_nat_vars(inner, out);
                    }
                }
                for t in &shape.suffix {
                    self.collect_free_nat_vars(t, out);
                }
            }
            Type::Union(members) => {
                for m in members {
                    self.collect_free_nat_vars(m, out);
                }
            }
            _ => {}
        }
    }

    fn collect_free_nat_vars_in_nat(&self, nat: &NatType, out: &mut Vec<NatVarId>) {
        let resolved = self.resolve_nat(nat);
        match &resolved {
            NatType::Var(id) => {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            NatType::Add(l, r) | NatType::Mul(l, r) => {
                self.collect_free_nat_vars_in_nat(l, out);
                self.collect_free_nat_vars_in_nat(r, out);
            }
            _ => {}
        }
    }

    /// Collect unbound effect variables in a type.
    pub fn free_effect_vars(&self, ty: &Type) -> Vec<EffectVarId> {
        let mut vars = Vec::new();
        self.collect_free_effect_vars(ty, &mut vars);
        vars
    }

    fn collect_free_effect_vars(&self, ty: &Type, out: &mut Vec<EffectVarId>) {
        let resolved = self.resolve_type(ty);
        match &resolved {
            Type::Fun { params, effect, ret } => {
                for p in params {
                    self.collect_free_effect_vars(p, out);
                }
                self.collect_free_effect_vars_in_row(effect, out);
                self.collect_free_effect_vars(ret, out);
            }
            Type::List(inner) | Type::Optional(inner)
            | Type::Set(inner) | Type::FrozenSet(inner)
            | Type::TupleVar(inner) | Type::TypeType(inner)
            | Type::TypeGuard(inner) | Type::TypeIs(inner) => {
                self.collect_free_effect_vars(inner, out);
            }
            Type::TupleShape(shape) => {
                for t in &shape.prefix {
                    self.collect_free_effect_vars(t, out);
                }
                if let Some(middle) = &shape.middle {
                    if let TupleMiddle::Unbounded(inner) = middle {
                        self.collect_free_effect_vars(inner, out);
                    }
                }
                for t in &shape.suffix {
                    self.collect_free_effect_vars(t, out);
                }
            }
            Type::Union(members) => {
                for m in members {
                    self.collect_free_effect_vars(m, out);
                }
            }
            _ => {}
        }
    }

    fn collect_free_effect_vars_in_row(&self, row: &EffectRow, out: &mut Vec<EffectVarId>) {
        let resolved = self.resolve_effect(row);
        match &resolved {
            EffectRow::Var(id) => {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            EffectRow::Extend { rest, .. } => {
                self.collect_free_effect_vars_in_row(rest, out);
            }
            EffectRow::Empty => {}
        }
    }
}

// ── Display helpers ──

impl Subst {
    /// Pretty-print a type (resolved).
    pub fn display_type(&self, ty: &Type) -> String {
        let resolved = self.deep_resolve_type(ty);
        match &resolved {
            Type::Int => "int".to_string(),
            Type::Float => "float".to_string(),
            Type::Complex => "complex".to_string(),
            Type::Bool => "bool".to_string(),
            Type::Str => "str".to_string(),
            Type::None => "None".to_string(),
            Type::Bytes => "bytes".to_string(),
            Type::Unknown => "?".to_string(),
            Type::Var(id) => format!("t{}", id.0),
            Type::TypeGuard(inner) => format!("TypeGuard[{}]", self.display_type(inner)),
            Type::TypeIs(inner) => format!("TypeIs[{}]", self.display_type(inner)),
            Type::Tensor(dims) => {
                let ds: Vec<String> = dims.iter().map(|d| self.display_nat(d)).collect();
                format!("Tensor[{}]", ds.join(", "))
            }
            Type::Fun { params, effect, ret } => {
                let ps: Vec<String> = params.iter().map(|p| self.display_type(p)).collect();
                let eff = self.display_effect(&resolved, effect);
                format!("({}) {eff}-> {}", ps.join(", "), self.display_type(ret))
            }
            Type::Record { name, .. } => name.clone(),
            Type::ValueObject { name, .. } => name.clone(),
            Type::List(inner) => format!("list[{}]", self.display_type(inner)),
            Type::Dict(k, v) => {
                format!("dict[{}, {}]", self.display_type(k), self.display_type(v))
            }
            Type::Mapping(k, v) => {
                format!("Mapping[{}, {}]", self.display_type(k), self.display_type(v))
            }
            Type::Tuple(elts) => {
                let es: Vec<String> = elts.iter().map(|t| self.display_type(t)).collect();
                format!("tuple[{}]", es.join(", "))
            }
            Type::TupleShape(shape) => {
                let mut parts: Vec<String> = shape.prefix.iter().map(|t| self.display_type(t)).collect();
                if let Some(middle) = &shape.middle {
                    parts.push(match middle {
                        TupleMiddle::Unbounded(inner) => {
                            format!("*tuple[{}, ...]", self.display_type(inner))
                        }
                        TupleMiddle::TypeVarTuple(id) => format!("*Ts{}", id.0),
                    });
                }
                parts.extend(shape.suffix.iter().map(|t| self.display_type(t)));
                format!("tuple[{}]", parts.join(", "))
            }
            Type::Optional(inner) => format!("{}?", self.display_type(inner)),
            Type::Union(members) => {
                let ms: Vec<String> = members.iter().map(|m| self.display_type(m)).collect();
                ms.join(" | ")
            }
            Type::Any => "Any".to_string(),
            Type::Never => "Never".to_string(),
            Type::Literal(v) => match v {
                LiteralValue::Int(n) => format!("Literal[{}]", n),
                LiteralValue::Str(s) => format!("Literal[\"{}\"]", s),
                LiteralValue::Bool(b) => format!("Literal[{}]", if *b { "True" } else { "False" }),
                LiteralValue::Bytes(bs) => format!("Literal[b\"{}\"]", String::from_utf8_lossy(bs)),
                LiteralValue::None => "Literal[None]".to_string(),
            },
            Type::LiteralString => "LiteralString".to_string(),
            Type::Set(inner) => format!("set[{}]", self.display_type(inner)),
            Type::FrozenSet(inner) => format!("frozenset[{}]", self.display_type(inner)),
            Type::TupleVar(inner) => format!("tuple[{}, ...]", self.display_type(inner)),
            Type::TypeType(inner) => format!("type[{}]", self.display_type(inner)),
        }
    }

    fn display_effect(&self, _ty: &Type, eff: &EffectRow) -> String {
        let resolved = self.deep_resolve_effect(eff);
        match &resolved {
            EffectRow::Empty => String::new(),
            EffectRow::Var(_) => String::new(),
            EffectRow::Extend { .. } => {
                let mut labels = Vec::new();
                let mut current = resolved.clone();
                loop {
                    match current {
                        EffectRow::Extend { label, rest } => {
                            labels.push(label);
                            current = self.deep_resolve_effect(&rest);
                        }
                        _ => break,
                    }
                }
                format!("-[{}]", labels.join(", "))
            }
        }
    }

    pub fn display_nat(&self, nat: &NatType) -> String {
        let resolved = self.deep_resolve_nat(nat);
        match &resolved {
            NatType::Lit(n) => n.to_string(),
            NatType::Var(id) => format!("n{}", id.0),
            NatType::Add(l, r) => {
                format!("{} + {}", self.display_nat(l), self.display_nat(r))
            }
            NatType::Mul(l, r) => {
                format!("{} * {}", self.display_nat(l), self.display_nat(r))
            }
            NatType::Unknown => "?".to_string(),
        }
    }
}
