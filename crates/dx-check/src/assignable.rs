//! Assignability — directional subtyping for Python typing.
//!
//! `is_assignable(value, target, hierarchy)` returns true if a value of type
//! `value` can be assigned to a location of type `target`.
//!
//! Supports: numeric tower, Optional, nominal subtyping (class hierarchy),
//! structural subtyping (Record ↔ Record for Protocols), container variance.

use std::collections::{HashMap, HashSet};
use dx_ir::types::*;
use crate::subst::Subst;

/// Class hierarchy — tracks `class Foo(Bar, Baz):` relationships.
#[derive(Debug, Default)]
pub struct ClassHierarchy {
    /// child → set of direct parents
    parents: HashMap<String, Vec<String>>,
}

impl ClassHierarchy {
    pub fn new() -> Self { Self::default() }

    /// Record `class child(parent1, parent2, ...)`
    pub fn add(&mut self, child: &str, bases: &[String]) {
        self.parents.insert(child.to_string(), bases.to_vec());
    }

    /// Is `child` a subclass of `ancestor`? (transitive)
    pub fn is_subclass(&self, child: &str, ancestor: &str) -> bool {
        if child == ancestor { return true; }
        let mut visited = HashSet::new();
        self.is_subclass_inner(child, ancestor, &mut visited)
    }

    fn is_subclass_inner(&self, child: &str, ancestor: &str, visited: &mut HashSet<String>) -> bool {
        if !visited.insert(child.to_string()) { return false; }
        if let Some(parents) = self.parents.get(child) {
            for parent in parents {
                if parent == ancestor { return true; }
                if self.is_subclass_inner(parent, ancestor, visited) { return true; }
            }
        }
        false
    }

    /// Get the direct parents of a class.
    pub fn parents(&self, name: &str) -> Option<&Vec<String>> {
        self.parents.get(name)
    }

    /// Get the base type name for a class (first non-Protocol, non-Generic parent)
    pub fn base_primitive(&self, name: &str) -> Option<&str> {
        if let Some(parents) = self.parents.get(name) {
            for p in parents {
                match p.as_str() {
                    "int" | "float" | "str" | "bool" | "bytes" => return Some(p.as_str()),
                    "Protocol" | "Generic" | "ABC" | "object" | "TypedDict"
                    | "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag" => continue,
                    _ => {
                        // Check transitively
                        if let Some(base) = self.base_primitive(p) {
                            return Some(base);
                        }
                    }
                }
            }
        }
        None
    }

    /// Get the direct parent class names for a given class.
    pub fn direct_parents(&self, name: &str) -> &[String] {
        self.parents.get(name).map(|v| v.as_slice()).unwrap_or(&[])
    }
}

/// Check if `value` type is assignable to `target` type.
pub fn is_assignable(value: &Type, target: &Type, subst: &Subst, hierarchy: &ClassHierarchy) -> bool {
    let v = subst.resolve_type(value);
    let t = subst.resolve_type(target);
    check(&v, &t, hierarchy)
}

fn callable_prefix_and_gradual<'a>(params: &'a [Type]) -> (&'a [Type], bool) {
    if params.last().is_some_and(|p| matches!(p, Type::Unknown)) {
        (&params[..params.len().saturating_sub(1)], true)
    } else {
        (params, false)
    }
}

fn tuple_is_any_variadic(ty: &Type) -> bool {
    matches!(ty, Type::TupleVar(inner) if matches!(inner.as_ref(), Type::Any))
}

fn tuple_shape_accepts_fixed(items: &[Type], shape: &TupleShape, h: &ClassHierarchy) -> bool {
    if items.len() < shape.prefix.len() + shape.suffix.len() {
        return false;
    }
    if !items.iter().take(shape.prefix.len()).zip(shape.prefix.iter()).all(|(v, t)| check(v, t, h)) {
        return false;
    }
    if !items[items.len() - shape.suffix.len()..].iter().zip(shape.suffix.iter()).all(|(v, t)| check(v, t, h)) {
        return false;
    }
    let middle_items = &items[shape.prefix.len()..items.len() - shape.suffix.len()];
    match &shape.middle {
        None => middle_items.is_empty(),
        Some(TupleMiddle::Unbounded(inner)) => middle_items.iter().all(|item| check(item, inner, h)),
        Some(TupleMiddle::TypeVarTuple(_)) => true,
    }
}

fn tuple_shape_assignable_to_variadic(shape: &TupleShape, inner: &Type, h: &ClassHierarchy) -> bool {
    if matches!(inner, Type::Any) {
        return true;
    }
    if !shape.prefix.iter().all(|item| check(item, inner, h)) {
        return false;
    }
    if !shape.suffix.iter().all(|item| check(item, inner, h)) {
        return false;
    }
    match &shape.middle {
        None => true,
        Some(TupleMiddle::Unbounded(middle)) => check(middle, inner, h),
        Some(TupleMiddle::TypeVarTuple(_)) => true,
    }
}

fn tuple_shape_assignable_to_shape(src: &TupleShape, dst: &TupleShape, h: &ClassHierarchy) -> bool {
    match &src.middle {
        None => {
            let mut items = src.prefix.clone();
            items.extend(src.suffix.clone());
            tuple_shape_accepts_fixed(&items, dst, h)
        }
        Some(TupleMiddle::Unbounded(inner)) => {
            if dst.middle.is_none() {
                return false;
            }
            if src.prefix.len() < dst.prefix.len() || src.suffix.len() < dst.suffix.len() {
                return false;
            }
            if !src.prefix.iter().take(dst.prefix.len()).zip(dst.prefix.iter()).all(|(v, t)| check(v, t, h)) {
                return false;
            }
            if !src.suffix[src.suffix.len() - dst.suffix.len()..].iter().zip(dst.suffix.iter()).all(|(v, t)| check(v, t, h)) {
                return false;
            }
            match dst.middle.as_ref().unwrap() {
                TupleMiddle::Unbounded(dst_inner) => check(inner, dst_inner, h),
                TupleMiddle::TypeVarTuple(_) => true,
            }
        }
        Some(TupleMiddle::TypeVarTuple(_)) => true,
    }
}

fn check(value: &Type, target: &Type, h: &ClassHierarchy) -> bool {
    // Identity
    if value == target { return true; }

    // Unknown (= Any) is compatible with everything
    if matches!(value, Type::Unknown) || matches!(target, Type::Unknown) { return true; }

    // Var — unresolved type variable, treat as compatible
    if matches!(value, Type::Var(_)) || matches!(target, Type::Var(_)) { return true; }

    match (value, target) {
        (_, Type::Record { name, .. }) if name == "object" => true,

        // ── Numeric tower (PEP 484) ──
        (Type::Bool, Type::Int | Type::Float | Type::Complex) => true,
        (Type::Int, Type::Float | Type::Complex) => true,
        (Type::Float, Type::Complex) => true,
        (Type::TypeGuard(_), Type::Bool) | (Type::TypeIs(_), Type::Bool) => true,
        (Type::TypeGuard(a), Type::TypeGuard(b)) => check(a, b, h),
        (Type::TypeIs(a), Type::TypeIs(b)) => check(a, b, h) && check(b, a, h),

        // ── None ──
        (Type::None, Type::Optional(_)) => true,
        (v, Type::Optional(inner)) => check(v, inner, h),
        (Type::Optional(inner), t) => check(inner, t, h),

        // ── List ──
        (Type::List(a), Type::List(b)) => check(a, b, h) && check(b, a, h),

        // ── Dict ──
        (Type::Dict(k1, v1), Type::Dict(k2, v2)) => check(k1, k2, h) && check(v1, v2, h),
        (Type::Dict(k1, v1), Type::Mapping(k2, v2))
        | (Type::Mapping(k1, v1), Type::Dict(k2, v2))
        | (Type::Mapping(k1, v1), Type::Mapping(k2, v2)) => check(k1, k2, h) && check(v1, v2, h),

        // ── Tuple ──
        (Type::Tuple(a), Type::Tuple(b)) => {
            // tuple[T, ...] pattern disabled — can't distinguish from tuple[T, GenericResolvesToUnknown]
            let has_unknown = a.iter().any(|t| *t == Type::Unknown)
                || b.iter().any(|t| *t == Type::Unknown);
            if has_unknown {
                // Variadic tuple — accept any length difference
                true
            } else if a.len() != b.len() {
                false
            } else {
                a.iter().zip(b.iter()).all(|(x, y)| check(x, y, h))
            }
        }
        (Type::Tuple(items), Type::TupleVar(inner)) => {
            matches!(inner.as_ref(), Type::Any) || items.iter().all(|item| check(item, inner, h))
        }
        (Type::Tuple(items), Type::TupleShape(shape)) => {
            tuple_is_any_variadic(value) || tuple_shape_accepts_fixed(items, shape, h)
        }
        (Type::TupleVar(inner), Type::TupleShape(shape)) => {
            matches!(inner.as_ref(), Type::Any) && shape.middle.is_some()
        }
        (Type::TupleShape(shape), Type::TupleVar(inner)) => {
            tuple_shape_assignable_to_variadic(shape, inner, h)
        }
        (Type::TupleShape(shape), Type::TupleShape(target_shape)) => {
            tuple_shape_assignable_to_shape(shape, target_shape, h)
        }
        (Type::TupleShape(shape), Type::Tuple(_)) => {
            matches!(shape.middle, Some(TupleMiddle::TypeVarTuple(_)))
        }

        // ── Record (class instances) — nominal + structural ──
        (Type::Record { name: n1, .. }, Type::Record { name: n2, .. }) => {
            if n1 == n2 { return true; }
            // Nominal subtyping
            if h.is_subclass(n1, n2) { return true; }
            // Structural: Protocol target accepts any type (duck typing)
            if h.is_subclass(n2, "Protocol") { return true; }
            // TypedDict structural: both are TypedDicts → compatible
            if h.is_subclass(n1, "TypedDict") && h.is_subclass(n2, "TypedDict") { return true; }
            false
        }

        // Record assignable to primitive if it inherits from that primitive
        (Type::Record { name, .. }, Type::Int) => h.base_primitive(name) == Some("int"),
        (Type::Record { name, .. }, Type::Float) => {
            matches!(h.base_primitive(name), Some("float" | "int"))
        }
        (Type::Record { name, .. }, Type::Complex) => {
            matches!(h.base_primitive(name), Some("complex" | "float" | "int"))
        }
        (Type::Record { name, .. }, Type::Str) => h.base_primitive(name) == Some("str"),
        (Type::Record { name, .. }, Type::Bool) => h.base_primitive(name) == Some("bool"),
        (Type::Record { name, .. }, Type::Bytes) => h.base_primitive(name) == Some("bytes"),

        // Record ↔ Dict (TypedDict is-a dict)
        (Type::Record { .. }, Type::Dict(..) | Type::Mapping(..))
        | (Type::Dict(..) | Type::Mapping(..), Type::Record { .. }) => true,

        // Record ↔ Fun (callable Protocol / __call__)
        (Type::Record { .. }, Type::Fun { .. }) | (Type::Fun { .. }, Type::Record { .. }) => true,

        // Record ↔ Tuple (NamedTuple)
        (Type::Record { .. }, Type::Tuple(_)) | (Type::Tuple(_), Type::Record { .. }) => true,

        // List ↔ Tuple
        (Type::List(_), Type::Tuple(_)) | (Type::Tuple(_), Type::List(_)) => true,

        // ── Function (Callable subtyping) ──
        (Type::Fun { params: p1, ret: r1, .. }, Type::Fun { params: p2, ret: r2, .. }) => {
            let (p1_prefix, p1_gradual) = callable_prefix_and_gradual(p1);
            let (p2_prefix, p2_gradual) = callable_prefix_and_gradual(p2);
            let has_paramspec_artifacts = p1_prefix.iter().chain(p2_prefix.iter()).any(|p| matches!(p, Type::Var(_)));
            if has_paramspec_artifacts {
                return check(r1, r2, h);
            }
            if p1_gradual || p2_gradual {
                if !check(r1, r2, h) {
                    return false;
                }
                if p1_gradual && p2_gradual && p1_prefix.len() < p2_prefix.len() {
                    return false;
                }
                if p1_prefix.len() < p2_prefix.len() && !p1_gradual {
                    return false;
                }
                if p2_prefix.len() < p1_prefix.len() && !p2_gradual {
                    return false;
                }
                let shared = p1_prefix.len().min(p2_prefix.len());
                for (vp, tp) in p1_prefix.iter().take(shared).zip(p2_prefix.iter().take(shared)) {
                    if !check(tp, vp, h) {
                        return false;
                    }
                }
                return true;
            }
            // Check if all param/return types are concrete (no Var, no Unknown)
            let all_concrete = p1_prefix.iter()
                .chain(p2_prefix.iter())
                .chain(std::iter::once(r1.as_ref()))
                .chain(std::iter::once(r2.as_ref()))
                .all(|t| !matches!(t, Type::Var(_) | Type::Unknown));
            if all_concrete {
                // Strict: arity must match, return covariant, params contravariant
                if p1_prefix.len() != p2_prefix.len() { return false; }
                if !check(r1, r2, h) { return false; }
                for (vp, tp) in p1_prefix.iter().zip(p2_prefix.iter()) {
                    // Contravariant: target param must be assignable to value param
                    if !check(tp, vp, h) { return false; }
                }
                true
            } else {
                // Lenient: just check return type
                check(r1, r2, h)
            }
        }

        // ── Value objects ──
        (Type::ValueObject { name: n1, .. }, Type::ValueObject { name: n2, .. }) => n1 == n2,
        // ValueObject assignable to its base type (class StrSub(str) → assignable to str)
        (Type::ValueObject { base, .. }, target) => check(base, target, h),

        // ── Tensor ──
        (Type::Tensor(_), Type::Tensor(_)) => true,

        // ── Bytes ──
        (Type::Bytes, Type::Bytes) => true,
        (Type::Complex, Type::Complex) => true,

        // ── Container vs primitive: could be overloaded, be safe ──
        (Type::List(_), _) | (_, Type::List(_)) => true,
        (Type::Dict(..), _) | (_, Type::Dict(..)) => true,
        (Type::Mapping(..), _) | (_, Type::Mapping(..)) => true,

        // ── Union ──
        // Union as value: ALL members must be assignable to target
        (Type::Union(members), target) => {
            members.iter().all(|m| check(m, target, h))
        }
        // Union as target: value must be assignable to ANY member
        (value, Type::Union(members)) => {
            members.iter().any(|m| check(value, m, h))
        }

        // ── Any / Never ──
        (Type::Any, _) | (_, Type::Any) => true,
        (Type::Never, _) => true,

        // ── Literal widening ──
        (Type::Literal(LiteralValue::Int(_)), Type::Int) => true,
        (Type::Literal(LiteralValue::Int(_)), Type::Float) => true, // int literal promotes to float
        (Type::Literal(LiteralValue::Int(_)), Type::Complex) => true,
        (Type::Literal(LiteralValue::Str(_)), Type::Str) => true,
        (Type::Literal(LiteralValue::Str(_)), Type::LiteralString) => true,
        (Type::Literal(LiteralValue::Bool(_)), Type::Bool) => true,
        (Type::Literal(LiteralValue::Bool(_)), Type::Int) => true, // bool <: int
        (Type::Literal(LiteralValue::Bool(_)), Type::Float) => true,
        (Type::Literal(LiteralValue::Bool(_)), Type::Complex) => true,
        (Type::Literal(LiteralValue::Bytes(_)), Type::Bytes) => true,
        (Type::Literal(LiteralValue::None), Type::None) => true,
        // Literal compatibility — values must match exactly.
        (Type::Literal(LiteralValue::Int(a)), Type::Literal(LiteralValue::Int(b))) => a == b,
        (Type::Literal(LiteralValue::Str(a)), Type::Literal(LiteralValue::Str(b))) => a == b,
        (Type::Literal(LiteralValue::Bool(a)), Type::Literal(LiteralValue::Bool(b))) => a == b,
        (Type::Literal(_), Type::Literal(_)) => value == target,
        // Plain primitive types are not assignable to exact Literal values.
        (Type::None, Type::Literal(LiteralValue::None)) => true,

        // ── LiteralString ──
        (Type::LiteralString, Type::Str) => true,
        (Type::LiteralString, Type::LiteralString) => true,

        // ── Set ──
        (Type::Set(a), Type::Set(b)) => check(a, b, h),

        // ── FrozenSet ──
        (Type::FrozenSet(a), Type::FrozenSet(b)) => check(a, b, h),

        // ── TupleVar ──
        (Type::TupleVar(a), Type::TupleVar(b)) => check(a, b, h),
        (Type::TupleVar(inner), Type::Tuple(_)) => matches!(inner.as_ref(), Type::Any | Type::Unknown),

        // ── TypeType ──
        (_, Type::TypeType(inner)) if matches!(inner.as_ref(), Type::Record { name, .. } if name == "object") => {
            matches!(value, Type::TypeType(_))
        }
        (Type::TypeType(a), Type::TypeType(b)) => check(a, b, h),
        (Type::TypeType(_), Type::Fun { .. }) => true,

        // ── Cross-kind: incompatible ──
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Subst { Subst::new() }

    #[test]
    fn numeric_tower() {
        let h = ClassHierarchy::new();
        assert!(is_assignable(&Type::Bool, &Type::Int, &s(), &h));
        assert!(is_assignable(&Type::Int, &Type::Float, &s(), &h));
        assert!(!is_assignable(&Type::Float, &Type::Int, &s(), &h));
        assert!(!is_assignable(&Type::Str, &Type::Int, &s(), &h));
    }

    #[test]
    fn class_hierarchy() {
        let mut h = ClassHierarchy::new();
        h.add("Dog", &["Animal".into()]);
        h.add("GoldenRetriever", &["Dog".into()]);

        let dog = Type::Record { name: "Dog".into(), fields: vec![] };
        let animal = Type::Record { name: "Animal".into(), fields: vec![] };
        let gr = Type::Record { name: "GoldenRetriever".into(), fields: vec![] };

        assert!(is_assignable(&dog, &animal, &s(), &h));
        assert!(is_assignable(&gr, &animal, &s(), &h)); // transitive
        assert!(!is_assignable(&animal, &dog, &s(), &h)); // not reverse
    }

    #[test]
    fn str_subclass() {
        let mut h = ClassHierarchy::new();
        h.add("StrSub", &["str".into()]);

        let strsub = Type::Record { name: "StrSub".into(), fields: vec![] };
        assert!(is_assignable(&strsub, &Type::Str, &s(), &h));
        assert!(!is_assignable(&Type::Str, &strsub, &s(), &h));
    }

    #[test]
    fn tuple_length() {
        let h = ClassHierarchy::new();
        let t1 = Type::Tuple(vec![Type::Int]);
        let t2 = Type::Tuple(vec![Type::Int, Type::Int]);
        assert!(!is_assignable(&t2, &t1, &s(), &h));
    }
}
