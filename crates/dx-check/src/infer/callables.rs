use super::*;

impl Checker {
    pub(super) fn callable_signature_from_fun(
        &self,
        fun_ty: &Type,
        meta: &OverloadSigMeta,
        drop_first: bool,
    ) -> Option<CallableSignature> {
        let Type::Fun { params, ret, .. } = self.subst.resolve_type(fun_ty) else {
            return None;
        };
        let skip = usize::from(drop_first);
        if params.len() < skip || meta.params.len() < skip {
            return None;
        }
        let mut saw_varargs = false;
        let params = params
            .into_iter()
            .skip(skip)
            .zip(meta.params.iter().skip(skip))
            .map(|(ty, meta)| {
                let mut kind = match meta.kind {
                    uir::ParamKind::Positional => ParamKind::Positional,
                    uir::ParamKind::PositionalOnly => ParamKind::PositionalOnly,
                    uir::ParamKind::KeywordOnly => ParamKind::KeywordOnly,
                    uir::ParamKind::Args => ParamKind::Args,
                    uir::ParamKind::Kwargs => ParamKind::Kwargs,
                };
                if saw_varargs && matches!(kind, ParamKind::Positional) {
                    kind = ParamKind::KeywordOnly;
                }
                if matches!(kind, ParamKind::Args) {
                    saw_varargs = true;
                }
                CallableParam {
                    name: meta.name.clone(),
                    ty,
                    kind,
                    has_default: meta.has_default,
                }
            })
            .collect();
        Some(CallableSignature { params, ret: *ret })
    }

    pub(super) fn callable_signature_from_plain_fun(&self, fun_ty: &Type) -> Option<CallableSignature> {
        let Type::Fun { params, ret, .. } = self.subst.resolve_type(fun_ty) else {
            return None;
        };
        let mut callable_params: Vec<CallableParam> = Vec::new();
        let has_gradual_tail = params.last().is_some_and(|p| matches!(p, Type::Unknown));
        let prefix_len = if has_gradual_tail {
            params.len().saturating_sub(1)
        } else {
            params.len()
        };
        for ty in params.into_iter().take(prefix_len) {
            callable_params.push(CallableParam {
                name: None,
                ty,
                kind: ParamKind::PositionalOnly,
                has_default: false,
            });
        }
        if has_gradual_tail {
            callable_params.push(CallableParam {
                name: None,
                ty: Type::Any,
                kind: ParamKind::Args,
                has_default: false,
            });
            callable_params.push(CallableParam {
                name: None,
                ty: Type::Any,
                kind: ParamKind::Kwargs,
                has_default: false,
            });
        }
        Some(CallableSignature {
            params: callable_params,
            ret: *ret,
        })
    }

    pub(super) fn callable_signature_from_binding(&self, binding: &env::Binding) -> Option<CallableSignature> {
        let Type::Fun { ret, .. } = self.subst.resolve_type(&binding.ty) else {
            return None;
        };
        let mut saw_varargs = false;
        let params = binding
            .callable_params
            .as_ref()?
            .iter()
            .map(|param| {
                let mut kind = match param.kind {
                    uir::ParamKind::Positional => ParamKind::Positional,
                    uir::ParamKind::PositionalOnly => ParamKind::PositionalOnly,
                    uir::ParamKind::KeywordOnly => ParamKind::KeywordOnly,
                    uir::ParamKind::Args => ParamKind::Args,
                    uir::ParamKind::Kwargs => ParamKind::Kwargs,
                };
                if saw_varargs && matches!(kind, ParamKind::Positional) {
                    kind = ParamKind::KeywordOnly;
                }
                if matches!(kind, ParamKind::Args) {
                    saw_varargs = true;
                }
                CallableParam {
                    name: param.name.clone(),
                    ty: param.ty.clone(),
                    kind,
                    has_default: param.has_default,
                }
            })
            .collect();
        Some(CallableSignature { params, ret: *ret })
    }

    pub(super) fn callable_signature_from_expr(&self, expr: &Expr) -> Option<CallableSignature> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if let (Some(binding), Some(meta)) = (self.env.lookup(name), self.function_meta.get(name))
                    && let Some(sig) = self.callable_signature_from_fun(&binding.ty, meta, false)
                {
                    return Some(sig);
                }
                let binding = self.env.lookup(name)?;
                if binding
                    .callable_params
                    .as_ref()
                    .is_some_and(|params| params.iter().any(|param| param.paramspec_component.is_some()))
                {
                    return None;
                }
                self.callable_signature_from_binding(binding)
            }
            _ => None,
        }
    }

    pub(super) fn callable_signature_params_equivalent(
        &self,
        left: &[CallableParam],
        right: &[CallableParam],
    ) -> bool {
        left.len() == right.len()
            && left.iter().zip(right.iter()).all(|(lhs, rhs)| {
                lhs.name == rhs.name
                    && lhs.kind == rhs.kind
                    && lhs.has_default == rhs.has_default
                    && Self::assert_type_equivalent(&lhs.ty, &rhs.ty)
            })
    }

    pub(super) fn bind_paramspec_from_callable_signature(
        &self,
        param_ty: &Type,
        source_sig: &CallableSignature,
        bindings: &mut HashMap<TypeVarId, Vec<CallableParam>>,
    ) -> bool {
        let Type::Fun { params, .. } = self.subst.resolve_type(param_ty) else {
            return true;
        };
        let Some(Type::Var(paramspec_id)) = params.last() else {
            return true;
        };
        let fixed_prefix = &params[..params.len().saturating_sub(1)];
        let Some(bound_params) = self.strip_callable_signature_prefix(source_sig, fixed_prefix) else {
            return false;
        };
        if let Some(existing) = bindings.get(paramspec_id) {
            self.callable_signature_params_equivalent(existing, &bound_params)
        } else {
            bindings.insert(*paramspec_id, bound_params);
            true
        }
    }

    pub(super) fn strip_callable_signature_prefix(
        &self,
        source_sig: &CallableSignature,
        fixed_prefix: &[Type],
    ) -> Option<Vec<CallableParam>> {
        if fixed_prefix.is_empty() {
            return Some(source_sig.params.clone());
        }

        let mut consumed = 0usize;
        let mut used_varargs_for_prefix = false;
        let varargs_index = source_sig
            .params
            .iter()
            .position(|param| matches!(param.kind, ParamKind::Args));

        for expected in fixed_prefix {
            if let Some(param) = source_sig.params.get(consumed) {
                match param.kind {
                    ParamKind::Positional | ParamKind::PositionalOnly => {
                        if !assignable::is_assignable(expected, &param.ty, &self.subst, &self.hierarchy) {
                            return None;
                        }
                        consumed += 1;
                        continue;
                    }
                    ParamKind::Args => {
                        if !assignable::is_assignable(expected, &param.ty, &self.subst, &self.hierarchy) {
                            return None;
                        }
                        used_varargs_for_prefix = true;
                        continue;
                    }
                    ParamKind::KeywordOnly | ParamKind::Kwargs => {}
                }
            }

            let Some(varargs_idx) = varargs_index else {
                return None;
            };
            let varargs = &source_sig.params[varargs_idx];
            if !assignable::is_assignable(expected, &varargs.ty, &self.subst, &self.hierarchy) {
                return None;
            }
            used_varargs_for_prefix = true;
        }

        let mut remainder = if consumed < source_sig.params.len() {
            source_sig.params[consumed..].to_vec()
        } else {
            Vec::new()
        };
        if used_varargs_for_prefix && remainder.is_empty() && let Some(varargs_idx) = varargs_index {
            remainder.push(source_sig.params[varargs_idx].clone());
        }
        Some(remainder)
    }

    pub(super) fn apply_paramspec_bindings_to_callable(
        &self,
        fun_ty: &Type,
        bindings: &HashMap<TypeVarId, Vec<CallableParam>>,
    ) -> Option<CallableSignature> {
        let Type::Fun { params, ret, .. } = self.subst.resolve_type(fun_ty) else {
            return None;
        };
        let mut out = Vec::new();
        for param_ty in params {
            match param_ty {
                Type::Var(id) => {
                    let bound = bindings.get(&id)?;
                    out.extend(bound.iter().cloned());
                }
                other => out.push(CallableParam {
                    name: None,
                    ty: other,
                    kind: ParamKind::PositionalOnly,
                    has_default: false,
                }),
            }
        }
        Some(CallableSignature { params: out, ret: *ret })
    }

    pub(super) fn callable_param_bindings(params: &[CallableParam]) -> Vec<CallableParamBinding> {
        params
            .iter()
            .map(|param| CallableParamBinding {
                name: param.name.clone(),
                ty: param.ty.clone(),
                kind: match param.kind {
                    ParamKind::Positional => uir::ParamKind::Positional,
                    ParamKind::PositionalOnly => uir::ParamKind::PositionalOnly,
                    ParamKind::KeywordOnly => uir::ParamKind::KeywordOnly,
                    ParamKind::Args => uir::ParamKind::Args,
                    ParamKind::Kwargs => uir::ParamKind::Kwargs,
                },
                has_default: param.has_default,
                paramspec_component: None,
            })
            .collect()
    }

    pub(super) fn callable_variants_subtype(
        &self,
        source_variants: &[CallableSignature],
        target_variants: &[CallableSignature],
    ) -> bool {
        if source_variants.is_empty() || target_variants.is_empty() {
            return false;
        }
        target_variants.iter().all(|target| {
            source_variants
                .iter()
                .any(|source| self.callable_signature_subtype(source, target))
        })
    }

    pub(super) fn callable_signature_subtype(
        &self,
        source: &CallableSignature,
        target: &CallableSignature,
    ) -> bool {
        if !assignable::is_assignable(&source.ret, &target.ret, &self.subst, &self.hierarchy) {
            return false;
        }

        let source_varargs = source.params.iter().find(|param| matches!(param.kind, ParamKind::Args));
        let source_varkwargs = source.params.iter().find(|param| matches!(param.kind, ParamKind::Kwargs));
        let target_has_gradual_tail = self.callable_signature_has_gradual_tail(target);
        let mut source_consumed = vec![false; source.params.len()];
        let mut positional_cursor = 0usize;

        for target_param in &target.params {
            match target_param.kind {
                ParamKind::PositionalOnly => {
                    if let Some(idx) =
                        self.next_source_positional_match(source, &source_consumed, positional_cursor)
                    {
                        let source_param = &source.params[idx];
                        if !matches!(source_param.kind, ParamKind::Positional | ParamKind::PositionalOnly) {
                            return false;
                        }
                        if !assignable::is_assignable(
                            &target_param.ty,
                            &source_param.ty,
                            &self.subst,
                            &self.hierarchy,
                        ) {
                            return false;
                        }
                        if target_param.has_default && !source_param.has_default {
                            return false;
                        }
                        source_consumed[idx] = true;
                        positional_cursor = idx + 1;
                    } else if let Some(varargs) = source_varargs {
                        if !assignable::is_assignable(
                            &target_param.ty,
                            &varargs.ty,
                            &self.subst,
                            &self.hierarchy,
                        ) {
                            return false;
                        }
                    } else {
                        return false;
                    }
                }
                ParamKind::Positional => {
                    if let Some(idx) =
                        self.next_source_positional_match(source, &source_consumed, positional_cursor)
                    {
                        let source_param = &source.params[idx];
                        if !matches!(source_param.kind, ParamKind::Positional) {
                            return false;
                        }
                        if !assignable::is_assignable(
                            &target_param.ty,
                            &source_param.ty,
                            &self.subst,
                            &self.hierarchy,
                        ) {
                            return false;
                        }
                        if target_param.has_default && !source_param.has_default {
                            return false;
                        }
                        source_consumed[idx] = true;
                        positional_cursor = idx + 1;
                    } else {
                        return false;
                    }
                }
                ParamKind::KeywordOnly => {
                    let Some(idx) = source.params.iter().enumerate().find_map(|(idx, source_param)| {
                        (!source_consumed[idx]
                            && source_param.name == target_param.name
                            && matches!(source_param.kind, ParamKind::Positional | ParamKind::KeywordOnly))
                        .then_some(idx)
                    }) else {
                        let Some(varkw) = source_varkwargs else {
                            return false;
                        };
                        if !assignable::is_assignable(
                            &target_param.ty,
                            &varkw.ty,
                            &self.subst,
                            &self.hierarchy,
                        ) {
                            return false;
                        }
                        continue;
                    };
                    let source_param = &source.params[idx];
                    if !assignable::is_assignable(
                        &target_param.ty,
                        &source_param.ty,
                        &self.subst,
                        &self.hierarchy,
                    ) {
                        return false;
                    }
                    if target_param.has_default && !source_param.has_default {
                        return false;
                    }
                    source_consumed[idx] = true;
                }
                ParamKind::Args => {
                    if target_has_gradual_tail {
                        continue;
                    }
                    let Some(varargs) = source_varargs else {
                        return false;
                    };
                    if !assignable::is_assignable(&target_param.ty, &varargs.ty, &self.subst, &self.hierarchy) {
                        return false;
                    }
                }
                ParamKind::Kwargs => {
                    if target_has_gradual_tail {
                        continue;
                    }
                    let Some(varkw) = source_varkwargs else {
                        return false;
                    };
                    if !assignable::is_assignable(&target_param.ty, &varkw.ty, &self.subst, &self.hierarchy) {
                        return false;
                    }
                }
            }
        }

        for (idx, source_param) in source.params.iter().enumerate() {
            if target_has_gradual_tail {
                break;
            }
            if source_consumed[idx] || source_param.has_default {
                continue;
            }
            if matches!(source_param.kind, ParamKind::Args | ParamKind::Kwargs) {
                continue;
            }
            return false;
        }

        true
    }

    pub(super) fn callable_signature_has_gradual_tail(&self, sig: &CallableSignature) -> bool {
        let varargs_any = sig
            .params
            .iter()
            .find(|param| matches!(param.kind, ParamKind::Args))
            .is_some_and(|param| matches!(self.subst.resolve_type(&param.ty), Type::Any | Type::Unknown));
        let varkwargs_any = sig
            .params
            .iter()
            .find(|param| matches!(param.kind, ParamKind::Kwargs))
            .is_some_and(|param| matches!(self.subst.resolve_type(&param.ty), Type::Any | Type::Unknown));
        varargs_any && varkwargs_any
    }

    pub(super) fn next_source_positional_match(
        &self,
        source: &CallableSignature,
        source_consumed: &[bool],
        start: usize,
    ) -> Option<usize> {
        source
            .params
            .iter()
            .enumerate()
            .skip(start)
            .find_map(|(idx, param)| {
                (!source_consumed[idx]
                    && matches!(param.kind, ParamKind::Positional | ParamKind::PositionalOnly))
                .then_some(idx)
            })
    }
}
