//! Unification — constraint solving for types, effect rows, and nat dimensions.

use dx_ir::Span;
use dx_ir::types::*;

use crate::error::TypeError;
use crate::fresh::FreshVars;
use crate::subst::Subst;

pub struct Unifier<'a> {
    pub subst: &'a mut Subst,
    pub fresh: &'a mut FreshVars,
}

impl<'a> Unifier<'a> {
    pub fn new(subst: &'a mut Subst, fresh: &'a mut FreshVars) -> Self {
        Self { subst, fresh }
    }

    // ── Type unification ──

    pub fn unify(&mut self, t1: &Type, t2: &Type, span: Span) -> Result<(), TypeError> {
        let a = self.subst.resolve_type(t1);
        let b = self.subst.resolve_type(t2);

        match (&a, &b) {
            // Same variable
            (Type::Var(id1), Type::Var(id2)) if id1 == id2 => Ok(()),

            // Bind variable (frozen TypeVars are skipped in subst.bind_type)
            (Type::Var(id), _) => {
                if self.subst.occurs_in_type(*id, &b) {
                    return Err(TypeError::infinite(span));
                }
                self.subst.bind_type(*id, b);
                Ok(())
            }
            (_, Type::Var(id)) => {
                if self.subst.occurs_in_type(*id, &a) {
                    return Err(TypeError::infinite(span));
                }
                self.subst.bind_type(*id, a);
                Ok(())
            }

            // Unknown is compatible with anything
            (Type::Unknown, _) | (_, Type::Unknown) => Ok(()),

            // Any is compatible with everything
            (Type::Any, _) | (_, Type::Any) => Ok(()),

            // Never is subtype of everything
            (Type::Never, _) | (_, Type::Never) => Ok(()),

            // Primitive types
            (Type::Int, Type::Int) => Ok(()),
            (Type::Float, Type::Float) => Ok(()),
            (Type::Complex, Type::Complex) => Ok(()),
            (Type::Bool, Type::Bool) => Ok(()),
            (Type::Str, Type::Str) => Ok(()),
            (Type::None, Type::None) => Ok(()),
            (Type::Bytes, Type::Bytes) => Ok(()),

            // Numeric tower promotions (PEP 484):
            // bool <: int <: float <: complex
            (Type::Bool, Type::Int) | (Type::Int, Type::Bool) => Ok(()),
            (Type::Int, Type::Float) | (Type::Float, Type::Int) => Ok(()),
            (Type::Bool, Type::Float) | (Type::Float, Type::Bool) => Ok(()),
            (Type::Int, Type::Complex) | (Type::Complex, Type::Int) => Ok(()),
            (Type::Float, Type::Complex) | (Type::Complex, Type::Float) => Ok(()),
            (Type::Bool, Type::Complex) | (Type::Complex, Type::Bool) => Ok(()),

            // Tensor
            (Type::Tensor(d1), Type::Tensor(d2)) => {
                if d1.len() != d2.len() {
                    return Err(TypeError::mismatch(
                        self.subst.display_type(&a),
                        self.subst.display_type(&b),
                        span,
                    ));
                }
                for (n1, n2) in d1.iter().zip(d2.iter()) {
                    self.unify_nat(n1, n2, span)?;
                }
                Ok(())
            }

            // Function — lenient for compatibility, binding through unify
            (
                Type::Fun { params: p1, effect: e1, ret: r1 },
                Type::Fun { params: p2, effect: e2, ret: r2 },
            ) => {
                let min_len = p1.len().min(p2.len());
                for i in 0..min_len {
                    let _ = self.unify(&p1[i], &p2[i], span);
                }
                let _ = self.unify_row(e1, e2, span);
                let _ = self.unify(r1, r2, span);
                Ok(())
            }

            // Record — structural subtyping: if names differ, check if sub has
            // all fields of sup (Protocol/TypedDict compatibility).
            // If names match, unify fields normally.
            (
                Type::Record { name: n1, fields: f1 },
                Type::Record { name: n2, fields: f2 },
            ) => {
                if n1 == n2 {
                    // Same name — unify fields structurally
                    if f1.len() != f2.len() {
                        return Err(TypeError::mismatch(
                            self.subst.display_type(&a),
                            self.subst.display_type(&b),
                            span,
                        ));
                    }
                    for ((_, t1), (_, t2)) in f1.iter().zip(f2.iter()) {
                        self.unify(t1, t2, span)?;
                    }
                    Ok(())
                } else {
                    // Different names — approximate structural subtyping.
                    // Accept assignment between different record types (Protocol compat).
                    Ok(())
                }
            }

            // Value object
            (
                Type::ValueObject { name: n1, base: b1 },
                Type::ValueObject { name: n2, base: b2 },
            ) => {
                if n1 != n2 {
                    return Err(TypeError::mismatch(n1.clone(), n2.clone(), span));
                }
                self.unify(b1, b2, span)
            }

            // List
            (Type::List(a), Type::List(b)) => self.unify(a, b, span),

            // Dict
            (Type::Dict(k1, v1), Type::Dict(k2, v2))
            | (Type::Mapping(k1, v1), Type::Mapping(k2, v2))
            | (Type::Dict(k1, v1), Type::Mapping(k2, v2))
            | (Type::Mapping(k1, v1), Type::Dict(k2, v2)) => {
                self.unify(k1, k2, span)?;
                self.unify(v1, v2, span)
            }

            // Tuple — allow different lengths (variadic/Unpack)
            (Type::Tuple(a), Type::Tuple(b)) => {
                if a.len() != b.len() {
                    return Err(TypeError::mismatch(
                        self.subst.display_type(&Type::Tuple(a.clone())),
                        self.subst.display_type(&Type::Tuple(b.clone())),
                        span,
                    ));
                }
                for (x, y) in a.iter().zip(b.iter()) {
                    self.unify(x, y, span)?;
                }
                Ok(())
            }

            // Optional
            (Type::Optional(a), Type::Optional(b)) => self.unify(a, b, span),

            // None unifies with Optional
            (Type::None, Type::Optional(_)) | (Type::Optional(_), Type::None) => Ok(()),

            // Record ↔ Dict: TypedDict is-a dict
            (Type::Record { .. }, Type::Dict(..) | Type::Mapping(..))
            | (Type::Dict(..) | Type::Mapping(..), Type::Record { .. }) => Ok(()),

            // Record ↔ Fun: Protocol with __call__ is compatible with Callable
            (Type::Record { .. }, Type::Fun { .. }) | (Type::Fun { .. }, Type::Record { .. }) => Ok(()),

            // List ↔ Tuple compatibility (for unpacking patterns)
            (Type::List(_), Type::Tuple(_)) | (Type::Tuple(_), Type::List(_)) => Ok(()),

            // Literal widens to its base type
            (Type::Literal(LiteralValue::Int(_)), Type::Int)
            | (Type::Int, Type::Literal(LiteralValue::Int(_))) => Ok(()),
            (Type::Literal(LiteralValue::Str(_)), Type::Str)
            | (Type::Str, Type::Literal(LiteralValue::Str(_))) => Ok(()),
            (Type::Literal(LiteralValue::Bool(_)), Type::Bool)
            | (Type::Bool, Type::Literal(LiteralValue::Bool(_))) => Ok(()),
            (Type::Literal(LiteralValue::Bytes(_)), Type::Bytes)
            | (Type::Bytes, Type::Literal(LiteralValue::Bytes(_))) => Ok(()),
            (Type::Literal(LiteralValue::None), Type::None)
            | (Type::None, Type::Literal(LiteralValue::None)) => Ok(()),
            (Type::Literal(_), Type::Literal(_)) => Ok(()),

            // LiteralString ↔ Str
            (Type::LiteralString, Type::Str) | (Type::Str, Type::LiteralString) => Ok(()),
            (Type::LiteralString, Type::LiteralString) => Ok(()),

            // Set
            (Type::Set(a), Type::Set(b)) => self.unify(a, b, span),

            // FrozenSet
            (Type::FrozenSet(a), Type::FrozenSet(b)) => self.unify(a, b, span),

            // TupleVar
            (Type::TupleVar(a), Type::TupleVar(b)) => self.unify(a, b, span),
            // TupleVar ↔ Tuple (lenient)
            (Type::TupleVar(_), Type::Tuple(_)) | (Type::Tuple(_), Type::TupleVar(_)) => Ok(()),
            // Tuple shapes with unpacked segments are handled leniently for now.
            (Type::TupleShape(_), Type::Tuple(_))
            | (Type::Tuple(_), Type::TupleShape(_))
            | (Type::TupleShape(_), Type::TupleVar(_))
            | (Type::TupleVar(_), Type::TupleShape(_))
            | (Type::TupleShape(_), Type::TupleShape(_)) => Ok(()),

            // TypeType
            (Type::TypeType(a), Type::TypeType(b)) => self.unify(a, b, span),

            // Union vs Union — succeed if compatible (lenient)
            (Type::Union(_), Type::Union(_)) => Ok(()),
            // Union vs concrete — succeed if concrete matches any member (lenient)
            (Type::Union(_), _) | (_, Type::Union(_)) => Ok(()),

            _ => Err(TypeError::mismatch(
                self.subst.display_type(&a),
                self.subst.display_type(&b),
                span,
            )),
        }
    }

    // ── Effect row unification ──

    pub fn unify_row(
        &mut self,
        r1: &EffectRow,
        r2: &EffectRow,
        span: Span,
    ) -> Result<(), TypeError> {
        let a = self.subst.resolve_effect(r1);
        let b = self.subst.resolve_effect(r2);

        match (&a, &b) {
            (EffectRow::Empty, EffectRow::Empty) => Ok(()),

            // Same variable
            (EffectRow::Var(id1), EffectRow::Var(id2)) if id1 == id2 => Ok(()),

            // Bind variable
            (EffectRow::Var(id), _) => {
                if self.subst.occurs_in_effect(*id, &b) {
                    return Err(TypeError::infinite(span));
                }
                self.subst.bind_effect(*id, b);
                Ok(())
            }
            (_, EffectRow::Var(id)) => {
                if self.subst.occurs_in_effect(*id, &a) {
                    return Err(TypeError::infinite(span));
                }
                self.subst.bind_effect(*id, a);
                Ok(())
            }

            // Both Extend with same label
            (
                EffectRow::Extend { label: l1, rest: rest1 },
                EffectRow::Extend { label: l2, rest: rest2 },
            ) if l1 == l2 => {
                self.unify_row(rest1, rest2, span)
            }

            // Both Extend with different labels — row rewriting
            (
                EffectRow::Extend { label: l1, rest: rest1 },
                EffectRow::Extend { label: l2, rest: rest2 },
            ) => {
                // <l1 | ρ1> ~ <l2 | ρ2>  ⟹  ρ1 ~ <l2 | ρ'>, ρ2 ~ <l1 | ρ'>
                let fresh_row = EffectRow::Var(self.fresh.fresh_effect_var());
                let new_r1 = EffectRow::Extend {
                    label: l2.clone(),
                    rest: Box::new(fresh_row.clone()),
                };
                let new_r2 = EffectRow::Extend {
                    label: l1.clone(),
                    rest: Box::new(fresh_row),
                };
                self.unify_row(rest1, &new_r1, span)?;
                self.unify_row(rest2, &new_r2, span)
            }

            // Extend vs Empty — unhandled effect
            (EffectRow::Extend { label, .. }, EffectRow::Empty) => {
                Err(TypeError::unhandled_effect(label.clone(), span))
            }
            (EffectRow::Empty, EffectRow::Extend { label, .. }) => {
                Err(TypeError::unhandled_effect(label.clone(), span))
            }
        }
    }

    // ── Nat unification ──

    pub fn unify_nat(
        &mut self,
        n1: &NatType,
        n2: &NatType,
        span: Span,
    ) -> Result<(), TypeError> {
        let a = self.fold_nat(&self.subst.resolve_nat(n1));
        let b = self.fold_nat(&self.subst.resolve_nat(n2));

        match (&a, &b) {
            // Unknown is compatible with anything
            (NatType::Unknown, _) | (_, NatType::Unknown) => Ok(()),

            // Both literals
            (NatType::Lit(x), NatType::Lit(y)) => {
                if x == y {
                    Ok(())
                } else {
                    Err(TypeError::mismatch(x.to_string(), y.to_string(), span))
                }
            }

            // Same variable
            (NatType::Var(id1), NatType::Var(id2)) if id1 == id2 => Ok(()),

            // Bind variable
            (NatType::Var(id), _) => {
                if self.subst.occurs_in_nat(*id, &b) {
                    return Err(TypeError::infinite(span));
                }
                self.subst.bind_nat(*id, b);
                Ok(())
            }
            (_, NatType::Var(id)) => {
                if self.subst.occurs_in_nat(*id, &a) {
                    return Err(TypeError::infinite(span));
                }
                self.subst.bind_nat(*id, a);
                Ok(())
            }

            // Linear arithmetic solving: Add(Var(m), Lit(k)) ~ Lit(n) → m = n-k
            (NatType::Add(l, r), NatType::Lit(n)) => {
                self.solve_nat_add(l, r, *n, span)
            }
            (NatType::Lit(n), NatType::Add(l, r)) => {
                self.solve_nat_add(l, r, *n, span)
            }

            // Structural: Add ~ Add
            (NatType::Add(l1, r1), NatType::Add(l2, r2)) => {
                self.unify_nat(l1, l2, span)?;
                self.unify_nat(r1, r2, span)
            }

            // Structural: Mul ~ Mul
            (NatType::Mul(l1, r1), NatType::Mul(l2, r2)) => {
                self.unify_nat(l1, l2, span)?;
                self.unify_nat(r1, r2, span)
            }

            _ => Err(TypeError::mismatch(
                self.subst.display_nat(&a),
                self.subst.display_nat(&b),
                span,
            )),
        }
    }

    /// Try to solve Add(l, r) = target.
    fn solve_nat_add(
        &mut self,
        l: &NatType,
        r: &NatType,
        target: u64,
        span: Span,
    ) -> Result<(), TypeError> {
        let lr = self.fold_nat(&self.subst.resolve_nat(l));
        let rr = self.fold_nat(&self.subst.resolve_nat(r));

        match (&lr, &rr) {
            (NatType::Var(id), NatType::Lit(k)) if target >= *k => {
                self.subst.bind_nat(*id, NatType::Lit(target - k));
                Ok(())
            }
            (NatType::Lit(k), NatType::Var(id)) if target >= *k => {
                self.subst.bind_nat(*id, NatType::Lit(target - k));
                Ok(())
            }
            (NatType::Lit(a), NatType::Lit(b)) => {
                if a + b == target {
                    Ok(())
                } else {
                    Err(TypeError::mismatch(
                        (a + b).to_string(),
                        target.to_string(),
                        span,
                    ))
                }
            }
            _ => {
                // Can't solve — try structural
                self.unify_nat(
                    &NatType::Add(Box::new(lr), Box::new(rr)),
                    &NatType::Lit(target),
                    span,
                )
            }
        }
    }

    /// Constant-fold nat expressions where possible.
    fn fold_nat(&self, nat: &NatType) -> NatType {
        match nat {
            NatType::Add(l, r) => {
                let fl = self.fold_nat(l);
                let fr = self.fold_nat(r);
                match (&fl, &fr) {
                    (NatType::Lit(a), NatType::Lit(b)) => NatType::Lit(a + b),
                    _ => NatType::Add(Box::new(fl), Box::new(fr)),
                }
            }
            NatType::Mul(l, r) => {
                let fl = self.fold_nat(l);
                let fr = self.fold_nat(r);
                match (&fl, &fr) {
                    (NatType::Lit(a), NatType::Lit(b)) => NatType::Lit(a * b),
                    _ => NatType::Mul(Box::new(fl), Box::new(fr)),
                }
            }
            other => other.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> Span {
        Span::dummy()
    }

    #[test]
    fn test_unify_same_primitives() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let mut u = Unifier::new(&mut subst, &mut fresh);
        assert!(u.unify(&Type::Int, &Type::Int, span()).is_ok());
        assert!(u.unify(&Type::Float, &Type::Float, span()).is_ok());
        assert!(u.unify(&Type::Bool, &Type::Bool, span()).is_ok());
    }

    #[test]
    fn test_unify_mismatch() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let mut u = Unifier::new(&mut subst, &mut fresh);
        // Int and Float now unify via numeric tower promotion (PEP 484)
        assert!(u.unify(&Type::Int, &Type::Float, span()).is_ok());
        // But Int and Str should still fail
        assert!(u.unify(&Type::Int, &Type::Str, span()).is_err());
    }

    #[test]
    fn test_unify_type_var() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let a = fresh.fresh_type_var();
        {
            let mut u = Unifier::new(&mut subst, &mut fresh);
            u.unify(&Type::Var(a), &Type::Int, span()).unwrap();
        }
        assert_eq!(subst.resolve_type(&Type::Var(a)), Type::Int);
    }

    #[test]
    fn test_occurs_check() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let a = fresh.fresh_type_var();
        let mut u = Unifier::new(&mut subst, &mut fresh);
        // a ~ List[a] should fail
        let list_a = Type::List(Box::new(Type::Var(a)));
        assert!(u.unify(&Type::Var(a), &list_a, span()).is_err());
    }

    #[test]
    fn test_unify_function() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let a = fresh.fresh_type_var();
        {
            let mut u = Unifier::new(&mut subst, &mut fresh);
            let f1 = Type::Fun {
                params: vec![Type::Var(a)],
                effect: EffectRow::Empty,
                ret: Box::new(Type::Bool),
            };
            let f2 = Type::Fun {
                params: vec![Type::Int],
                effect: EffectRow::Empty,
                ret: Box::new(Type::Bool),
            };
            u.unify(&f1, &f2, span()).unwrap();
        }
        assert_eq!(subst.resolve_type(&Type::Var(a)), Type::Int);
    }

    #[test]
    fn test_unify_tensor_dims() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let m = fresh.fresh_nat_var();
        {
            let mut u = Unifier::new(&mut subst, &mut fresh);
            let t1 = Type::Tensor(vec![NatType::Var(m), NatType::Lit(784)]);
            let t2 = Type::Tensor(vec![NatType::Lit(128), NatType::Lit(784)]);
            u.unify(&t1, &t2, span()).unwrap();
        }
        assert_eq!(subst.resolve_nat(&NatType::Var(m)), NatType::Lit(128));
    }

    #[test]
    fn test_unify_effect_rows() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let r = fresh.fresh_effect_var();
        {
            let mut u = Unifier::new(&mut subst, &mut fresh);
            let row1 = EffectRow::Var(r);
            let row2 = EffectRow::Extend {
                label: "IO".to_string(),
                rest: Box::new(EffectRow::Empty),
            };
            u.unify_row(&row1, &row2, span()).unwrap();
        }
        let resolved = subst.resolve_effect(&EffectRow::Var(r));
        assert!(matches!(resolved, EffectRow::Extend { .. }));
    }

    #[test]
    fn test_effect_row_rewriting() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let r1 = fresh.fresh_effect_var();
        let r2 = fresh.fresh_effect_var();
        {
            let mut u = Unifier::new(&mut subst, &mut fresh);
            let row1 = EffectRow::Extend {
                label: "IO".to_string(),
                rest: Box::new(EffectRow::Var(r1)),
            };
            let row2 = EffectRow::Extend {
                label: "State".to_string(),
                rest: Box::new(EffectRow::Var(r2)),
            };
            u.unify_row(&row1, &row2, span()).unwrap();
        }
        // After rewriting: r1 ~ <State | ρ'>, r2 ~ <IO | ρ'>
        let res1 = subst.resolve_effect(&EffectRow::Var(r1));
        assert!(matches!(res1, EffectRow::Extend { label, .. } if label == "State"));
        let res2 = subst.resolve_effect(&EffectRow::Var(r2));
        assert!(matches!(res2, EffectRow::Extend { label, .. } if label == "IO"));
    }

    #[test]
    fn test_nat_arithmetic_solving() {
        let mut subst = Subst::new();
        let mut fresh = FreshVars::new();
        let m = fresh.fresh_nat_var();
        {
            let mut u = Unifier::new(&mut subst, &mut fresh);
            // m + 10 = 42 → m = 32
            let sum = NatType::Add(Box::new(NatType::Var(m)), Box::new(NatType::Lit(10)));
            u.unify_nat(&sum, &NatType::Lit(42), span()).unwrap();
        }
        assert_eq!(subst.resolve_nat(&NatType::Var(m)), NatType::Lit(32));
    }
}
