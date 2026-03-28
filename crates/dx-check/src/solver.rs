//! Constraint solver for generic function calls.
//!
//! When calling a generic function like `identity(42)` where
//! `identity: Fun{params: [Var(T_frozen)], ret: Var(T_frozen)}`,
//! the solver creates fresh TypeVars, collects constraints from
//! argument-parameter pairs, and resolves the return type.

use std::collections::HashMap;
use dx_ir::types::*;
use crate::subst::Subst;

/// Solve TypeVar constraints for a generic function call.
/// Returns the resolved return type, or None if solving fails or is not needed.
pub fn solve_generic_call(
    func_params: &[Type],
    func_ret: &Type,
    arg_types: &[Type],
    subst: &Subst,
    _hierarchy: &crate::assignable::ClassHierarchy,
) -> Option<Type> {
    // Find all frozen TypeVarIds in the function params + return
    let frozen_vars = collect_frozen_vars(func_params, func_ret, subst);
    if frozen_vars.is_empty() {
        return None; // Not a generic call
    }

    // Create fresh mapping: frozen_id → fresh_id
    let mut mapping: HashMap<TypeVarId, TypeVarId> = HashMap::new();
    let mut next_id = 200_000u32; // high range to avoid collisions
    for &fv in &frozen_vars {
        mapping.insert(fv, TypeVarId(next_id));
        next_id += 1;
    }

    // Substitute frozen vars with fresh vars in params and return
    let fresh_params: Vec<Type> = func_params
        .iter()
        .map(|p| substitute(p, &mapping))
        .collect();
    let fresh_ret = substitute(func_ret, &mapping);

    // Collect constraints: for each arg-param pair, try to bind fresh vars
    let mut solve_subst: HashMap<TypeVarId, Type> = HashMap::new();
    let min = arg_types.len().min(fresh_params.len());
    for i in 0..min {
        let arg = resolve_deep(&arg_types[i], subst);
        let param = &fresh_params[i];
        collect_constraints(&arg, param, &mut solve_subst);
    }

    // Resolve the return type using collected bindings
    let resolved_ret = apply_solution(&fresh_ret, &solve_subst);
    Some(resolved_ret)
}

fn collect_frozen_vars(params: &[Type], ret: &Type, subst: &Subst) -> Vec<TypeVarId> {
    let mut vars = Vec::new();
    for p in params {
        collect_vars_in(p, subst, &mut vars);
    }
    collect_vars_in(ret, subst, &mut vars);
    vars.sort_by_key(|id| id.0);
    vars.dedup();
    vars
}

fn collect_vars_in(ty: &Type, subst: &Subst, out: &mut Vec<TypeVarId>) {
    match ty {
        Type::Var(id) if subst.frozen.contains(id) => out.push(*id),
        Type::Fun { params, ret, .. } => {
            for p in params {
                collect_vars_in(p, subst, out);
            }
            collect_vars_in(ret, subst, out);
        }
        Type::List(inner)
        | Type::Optional(inner)
        | Type::Set(inner)
        | Type::FrozenSet(inner)
        | Type::TupleVar(inner)
        | Type::TypeType(inner) => {
            collect_vars_in(inner, subst, out);
        }
        Type::Dict(k, v) | Type::Mapping(k, v) => {
            collect_vars_in(k, subst, out);
            collect_vars_in(v, subst, out);
        }
        Type::Tuple(elts) | Type::Union(elts) => {
            for e in elts {
                collect_vars_in(e, subst, out);
            }
        }
        Type::TupleShape(shape) => {
            for item in &shape.prefix {
                collect_vars_in(item, subst, out);
            }
            if let Some(middle) = &shape.middle {
                match middle {
                    TupleMiddle::Unbounded(inner) => collect_vars_in(inner, subst, out),
                    TupleMiddle::TypeVarTuple(id) if subst.frozen.contains(id) => out.push(*id),
                    TupleMiddle::TypeVarTuple(_) => {}
                }
            }
            for item in &shape.suffix {
                collect_vars_in(item, subst, out);
            }
        }
        Type::Record { fields, .. } => {
            for (_, t) in fields {
                collect_vars_in(t, subst, out);
            }
        }
        Type::ValueObject { base, .. } => {
            collect_vars_in(base, subst, out);
        }
        _ => {}
    }
}

fn substitute(ty: &Type, mapping: &HashMap<TypeVarId, TypeVarId>) -> Type {
    match ty {
        Type::Var(id) => {
            if let Some(&new_id) = mapping.get(id) {
                Type::Var(new_id)
            } else {
                ty.clone()
            }
        }
        Type::Fun { params, effect, ret } => Type::Fun {
            params: params.iter().map(|p| substitute(p, mapping)).collect(),
            effect: effect.clone(),
            ret: Box::new(substitute(ret, mapping)),
        },
        Type::List(inner) => Type::List(Box::new(substitute(inner, mapping))),
        Type::Set(inner) => Type::Set(Box::new(substitute(inner, mapping))),
        Type::FrozenSet(inner) => Type::FrozenSet(Box::new(substitute(inner, mapping))),
        Type::TupleVar(inner) => Type::TupleVar(Box::new(substitute(inner, mapping))),
        Type::TypeType(inner) => Type::TypeType(Box::new(substitute(inner, mapping))),
        Type::Optional(inner) => Type::Optional(Box::new(substitute(inner, mapping))),
        Type::Dict(k, v) => Type::Dict(
            Box::new(substitute(k, mapping)),
            Box::new(substitute(v, mapping)),
        ),
        Type::Mapping(k, v) => Type::Mapping(
            Box::new(substitute(k, mapping)),
            Box::new(substitute(v, mapping)),
        ),
        Type::Tuple(elts) => Type::Tuple(elts.iter().map(|e| substitute(e, mapping)).collect()),
        Type::TupleShape(shape) => Type::TupleShape(TupleShape {
            prefix: shape.prefix.iter().map(|e| substitute(e, mapping)).collect(),
            middle: shape.middle.as_ref().map(|middle| match middle {
                TupleMiddle::Unbounded(inner) => TupleMiddle::Unbounded(Box::new(substitute(inner, mapping))),
                TupleMiddle::TypeVarTuple(id) => {
                    mapping
                        .get(id)
                        .copied()
                        .map(TupleMiddle::TypeVarTuple)
                        .unwrap_or(TupleMiddle::TypeVarTuple(*id))
                }
            }),
            suffix: shape.suffix.iter().map(|e| substitute(e, mapping)).collect(),
        }),
        Type::Union(elts) => Type::Union(elts.iter().map(|e| substitute(e, mapping)).collect()),
        Type::Record { name, fields } => Type::Record {
            name: name.clone(),
            fields: fields
                .iter()
                .map(|(n, t)| (n.clone(), substitute(t, mapping)))
                .collect(),
        },
        Type::ValueObject { name, base } => Type::ValueObject {
            name: name.clone(),
            base: Box::new(substitute(base, mapping)),
        },
        _ => ty.clone(),
    }
}

fn collect_constraints(
    arg: &Type,
    param: &Type,
    bindings: &mut HashMap<TypeVarId, Type>,
) {
    match (arg, param) {
        // Fresh Var in param position — bind to arg type
        (_, Type::Var(id)) => {
            bindings.entry(*id).or_insert_with(|| arg.clone());
        }
        // Structural matching
        (Type::List(a), Type::List(b)) => collect_constraints(a, b, bindings),
        (Type::Set(a), Type::Set(b)) => collect_constraints(a, b, bindings),
        (Type::FrozenSet(a), Type::FrozenSet(b)) => collect_constraints(a, b, bindings),
        (Type::TupleVar(a), Type::TupleVar(b)) => collect_constraints(a, b, bindings),
        (Type::TypeType(a), Type::TypeType(b)) => collect_constraints(a, b, bindings),
        (Type::Optional(a), Type::Optional(b)) => collect_constraints(a, b, bindings),
        (Type::Dict(k1, v1), Type::Dict(k2, v2))
        | (Type::Mapping(k1, v1), Type::Mapping(k2, v2))
        | (Type::Dict(k1, v1), Type::Mapping(k2, v2))
        | (Type::Mapping(k1, v1), Type::Dict(k2, v2)) => {
            collect_constraints(k1, k2, bindings);
            collect_constraints(v1, v2, bindings);
        }
        (Type::Tuple(a), Type::Tuple(b)) if a.len() == b.len() => {
            for (x, y) in a.iter().zip(b.iter()) {
                collect_constraints(x, y, bindings);
            }
        }
        (Type::Tuple(items), Type::TupleShape(shape)) => {
            let min_len = shape.prefix.len() + shape.suffix.len();
            if items.len() < min_len {
                return;
            }
            for (x, y) in items.iter().take(shape.prefix.len()).zip(shape.prefix.iter()) {
                collect_constraints(x, y, bindings);
            }
            let suffix_start = items.len() - shape.suffix.len();
            for (x, y) in items[suffix_start..].iter().zip(shape.suffix.iter()) {
                collect_constraints(x, y, bindings);
            }
            if let Some(middle) = &shape.middle {
                match middle {
                    TupleMiddle::Unbounded(inner) => {
                        for item in &items[shape.prefix.len()..suffix_start] {
                            collect_constraints(item, inner, bindings);
                        }
                    }
                    TupleMiddle::TypeVarTuple(id) => {
                        let captured = items[shape.prefix.len()..suffix_start].to_vec();
                        let candidate = Type::Tuple(captured);
                        match bindings.get(id) {
                            Some(existing) if existing != &candidate => {}
                            _ => {
                                bindings.insert(*id, candidate);
                            }
                        }
                    }
                }
            }
        }
        (Type::Fun { params: p1, ret: r1, .. }, Type::Fun { params: p2, ret: r2, .. }) => {
            if let [Type::Var(id)] = p2.as_slice() {
                bindings.entry(*id).or_insert_with(|| Type::Tuple(p1.clone()));
                collect_constraints(r1, r2, bindings);
            } else if p1.len() == p2.len() {
                for (a, b) in p1.iter().zip(p2.iter()) {
                    collect_constraints(a, b, bindings);
                }
                collect_constraints(r1, r2, bindings);
            }
        }
        // Union: try to match against union members
        (_, Type::Union(members)) => {
            for m in members {
                collect_constraints(arg, m, bindings);
            }
        }
        (Type::Union(members), _) => {
            for m in members {
                collect_constraints(m, param, bindings);
            }
        }
        _ => {} // No constraint to collect
    }
}

fn apply_solution(ty: &Type, bindings: &HashMap<TypeVarId, Type>) -> Type {
    match ty {
        Type::Var(id) => bindings.get(id).cloned().unwrap_or_else(|| ty.clone()),
        Type::Fun { params, effect, ret } => {
            let solved_params: Vec<Type> = params.iter().map(|p| apply_solution(p, bindings)).collect();
            let params = if let [Type::Tuple(items)] = solved_params.as_slice() {
                items.clone()
            } else {
                solved_params
            };
            Type::Fun {
                params,
                effect: effect.clone(),
                ret: Box::new(apply_solution(ret, bindings)),
            }
        }
        Type::List(inner) => Type::List(Box::new(apply_solution(inner, bindings))),
        Type::Set(inner) => Type::Set(Box::new(apply_solution(inner, bindings))),
        Type::FrozenSet(inner) => Type::FrozenSet(Box::new(apply_solution(inner, bindings))),
        Type::TupleVar(inner) => Type::TupleVar(Box::new(apply_solution(inner, bindings))),
        Type::TypeType(inner) => Type::TypeType(Box::new(apply_solution(inner, bindings))),
        Type::Optional(inner) => Type::Optional(Box::new(apply_solution(inner, bindings))),
        Type::Dict(k, v) => Type::Dict(
            Box::new(apply_solution(k, bindings)),
            Box::new(apply_solution(v, bindings)),
        ),
        Type::Mapping(k, v) => Type::Mapping(
            Box::new(apply_solution(k, bindings)),
            Box::new(apply_solution(v, bindings)),
        ),
        Type::Tuple(elts) => {
            Type::Tuple(elts.iter().map(|e| apply_solution(e, bindings)).collect())
        }
        Type::TupleShape(shape) => {
            let mut prefix: Vec<Type> = shape.prefix.iter().map(|e| apply_solution(e, bindings)).collect();
            let mut suffix: Vec<Type> = shape.suffix.iter().map(|e| apply_solution(e, bindings)).collect();
            let middle = match &shape.middle {
                None => None,
                Some(TupleMiddle::Unbounded(inner)) => {
                    Some(TupleMiddle::Unbounded(Box::new(apply_solution(inner, bindings))))
                }
                Some(TupleMiddle::TypeVarTuple(id)) => match bindings.get(id) {
                    Some(Type::Tuple(items)) => {
                        prefix.extend(items.clone());
                        None
                    }
                    Some(Type::TupleVar(inner)) => Some(TupleMiddle::Unbounded(inner.clone())),
                    Some(Type::TupleShape(expanded)) => {
                        prefix.extend(expanded.prefix.clone());
                        let mut new_suffix = expanded.suffix.clone();
                        new_suffix.extend(suffix);
                        suffix = new_suffix;
                        expanded.middle.clone()
                    }
                    Some(other) => Some(TupleMiddle::Unbounded(Box::new(other.clone()))),
                    None => Some(TupleMiddle::TypeVarTuple(*id)),
                },
            };
            match middle {
                None => {
                    prefix.extend(suffix);
                    Type::Tuple(prefix)
                }
                Some(TupleMiddle::Unbounded(inner)) if prefix.is_empty() && suffix.is_empty() => {
                    Type::TupleVar(inner)
                }
                Some(middle) => Type::TupleShape(TupleShape { prefix, middle: Some(middle), suffix }),
            }
        }
        Type::Union(elts) => {
            Type::Union(elts.iter().map(|e| apply_solution(e, bindings)).collect())
        }
        Type::Record { name, fields } => Type::Record {
            name: name.clone(),
            fields: fields
                .iter()
                .map(|(n, t)| (n.clone(), apply_solution(t, bindings)))
                .collect(),
        },
        Type::ValueObject { name, base } => Type::ValueObject {
            name: name.clone(),
            base: Box::new(apply_solution(base, bindings)),
        },
        _ => ty.clone(),
    }
}

fn resolve_deep(ty: &Type, subst: &Subst) -> Type {
    subst.deep_resolve_type(ty)
}
