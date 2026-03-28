//! Fresh variable generation for type inference.

use dx_ir::types::{TypeVarId, NatVarId, EffectVarId};

/// Generates unique IDs for type, nat, and effect variables.
pub struct FreshVars {
    next_type: u32,
    next_nat: u32,
    next_effect: u32,
}

impl FreshVars {
    pub fn new() -> Self {
        Self { next_type: 0, next_nat: 0, next_effect: 0 }
    }

    pub fn fresh_type_var(&mut self) -> TypeVarId {
        let id = TypeVarId(self.next_type);
        self.next_type += 1;
        id
    }

    pub fn fresh_nat_var(&mut self) -> NatVarId {
        let id = NatVarId(self.next_nat);
        self.next_nat += 1;
        id
    }

    pub fn fresh_effect_var(&mut self) -> EffectVarId {
        let id = EffectVarId(self.next_effect);
        self.next_effect += 1;
        id
    }
}
