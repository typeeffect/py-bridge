use super::*;

impl Checker {
    pub(super) fn classify_call_target(&mut self, func: &Expr) -> Result<CallTarget, TypeError> {
        if let Some((class_name, explicit_type_args)) = self.constructor_target(func) {
            return Ok(CallTarget::ClassConstructor {
                class_name,
                explicit_type_args,
            });
        }

        let qualified_name = Self::extract_qualified_name(func);
        let func_ty = if let Some(ref qname) = qualified_name {
            if let Some(binding) = self.env.lookup(qname) {
                binding.ty.clone()
            } else {
                let root = qname.split('.').next().unwrap_or(qname);
                if self.env.lookup(root).is_none() && qname.contains('.') {
                    Type::Unknown
                } else {
                    self.infer_expr(func)?
                }
            }
        } else {
            self.infer_expr(func)?
        };
        let func_resolved = self.subst.resolve_type(&func_ty);
        if let Some(bound) = self.typevar_class_object_bound(&func_resolved) {
            return Ok(CallTarget::TypeVarClassObject { bound });
        }
        if let Some((class_name, explicit_type_args)) = self.class_symbol_call_target_from_type(&func_resolved) {
            return Ok(CallTarget::ClassObject {
                class_name,
                explicit_type_args,
            });
        }
        Ok(CallTarget::Callable {
            qualified_name,
            func_ty,
            func_resolved,
        })
    }

    pub(super) fn prepare_nonconstructor_call_args(
        &mut self,
        func_resolved: &Type,
        args: &[Expr],
        kwargs: &[(String, Expr)],
    ) -> Result<(Vec<Type>, Vec<Type>, Vec<(String, Type)>), TypeError> {
        let declared_params: Option<Vec<Type>> = match func_resolved {
            Type::Fun { params, .. } => Some(params.clone()),
            _ => None,
        };
        let saved_expected = self.expected_type.take();
        let mut positional_arg_types: Vec<Type> = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            if let Some(ref dp) = declared_params {
                if let Some(pt) = dp.get(i) {
                    let pt_resolved = self.subst.resolve_type(pt);
                    if !matches!(pt_resolved, Type::Unknown | Type::Var(_)) {
                        self.expected_type = Some(pt_resolved);
                    } else {
                        self.expected_type = None;
                    }
                } else {
                    self.expected_type = None;
                }
            } else {
                self.expected_type = None;
            }
            positional_arg_types.push(self.infer_expr(a)?);
        }
        self.expected_type = None;

        let mut kwarg_types = Vec::new();
        let mut named_kwarg_types = Vec::new();
        for (name, v) in kwargs {
            let ty = self.infer_expr(v)?;
            kwarg_types.push(ty.clone());
            named_kwarg_types.push((name.clone(), ty));
        }
        self.expected_type = saved_expected;

        let mut arg_types = positional_arg_types.clone();
        arg_types.extend(kwarg_types);
        Ok((arg_types, positional_arg_types, named_kwarg_types))
    }

    pub(super) fn overload_signature_matches(
        &self,
        sig: &Type,
        meta: Option<OverloadSigMeta>,
        positional_arg_types: &[Type],
        arg_is_starred: &[bool],
        named_kwarg_types: &[(String, Type)],
    ) -> bool {
        if let Type::Fun { params, .. } = sig {
            let meta = meta.unwrap_or(OverloadSigMeta {
                min_arity: params.len(),
                max_arity: Some(params.len()),
                has_varargs: false,
                has_varkwargs: false,
                varargs_index: None,
                params: params.iter().enumerate().map(|(idx, _)| OverloadParamMeta {
                    name: Some(format!("arg{idx}")),
                    kind: uir::ParamKind::Positional,
                    has_default: false,
                    annotation_unpack: false,
                    paramspec_component: None,
                    literal_bool: None,
                    default_bool: None,
                }).collect(),
                generator_sig: None,
                is_deprecated: false,
            });
            let has_starred = arg_is_starred.iter().any(|is_starred| *is_starred);
            let max_arity = meta.max_arity.unwrap_or(usize::MAX);
            if !has_starred && positional_arg_types.len() > max_arity {
                return false;
            }
            if has_starred && !meta.has_varargs {
                return false;
            }
            let mut filled = vec![false; meta.params.len()];
            let mut positional_slot = 0usize;

            for (arg_ty, is_starred) in positional_arg_types.iter().zip(arg_is_starred.iter()) {
                if *is_starred {
                    continue;
                }
                while positional_slot < meta.params.len()
                    && matches!(meta.params[positional_slot].kind, uir::ParamKind::KeywordOnly | uir::ParamKind::Kwargs)
                {
                    positional_slot += 1;
                }
                if positional_slot >= meta.params.len() {
                    return false;
                }
                let param_index = if matches!(meta.params[positional_slot].kind, uir::ParamKind::Args) {
                    positional_slot
                } else {
                    let idx = positional_slot;
                    filled[idx] = true;
                    positional_slot += 1;
                    idx
                };
                if !self.overload_arg_assignable(arg_ty, &params[param_index]) {
                    return false;
                }
            }

            for (kw_name, kw_ty) in named_kwarg_types {
                if kw_name == "**" {
                    if !meta.has_varkwargs {
                        return false;
                    }
                    continue;
                }
                let Some(param_index) = meta.params.iter().position(|param| {
                    param.name.as_deref() == Some(kw_name.as_str())
                        && !matches!(
                            param.kind,
                            uir::ParamKind::PositionalOnly | uir::ParamKind::Args | uir::ParamKind::Kwargs
                        )
                }) else {
                    if meta.has_varkwargs {
                        continue;
                    }
                    return false;
                };
                if filled[param_index] {
                    return false;
                }
                if !self.overload_arg_assignable(kw_ty, &params[param_index]) {
                    return false;
                }
                filled[param_index] = true;
            }

            if has_starred
                && !self.starred_args_match_variadic(params, &meta, positional_arg_types, arg_is_starred, &mut filled)
            {
                return false;
            }

            let required_missing = meta.params.iter().enumerate().any(|(idx, param)| {
                !filled[idx]
                    && !param.has_default
                    && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs)
            });
            !required_missing
        } else {
            false
        }
    }

    pub(super) fn overload_arg_assignable(&self, arg_ty: &Type, param_ty: &Type) -> bool {
        let at = self.subst.resolve_type(arg_ty);
        let pt = self.subst.resolve_type(param_ty);
        match &at {
            Type::Union(members) => members
                .iter()
                .all(|m| assignable::is_assignable(m, &pt, &self.subst, &self.hierarchy)),
            _ => assignable::is_assignable(&at, &pt, &self.subst, &self.hierarchy),
        }
    }

    pub(super) fn starred_args_match_variadic(
        &self,
        params: &[Type],
        meta: &OverloadSigMeta,
        arg_types: &[Type],
        arg_is_starred: &[bool],
        filled: &mut [bool],
    ) -> bool {
        let Some(varargs_index) = meta.varargs_index else {
            return false;
        };

        for (arg_ty, is_starred) in arg_types.iter().zip(arg_is_starred.iter()) {
            if !is_starred {
                continue;
            }
            let resolved = self.subst.resolve_type(arg_ty);
            let Some(elem_ty) = self.iterable_element_type(&resolved) else {
                return false;
            };

            for param_ty in params.iter().take(varargs_index + 1) {
                if !self.overload_arg_assignable(&elem_ty, param_ty) {
                    return false;
                }
            }
            for idx in 0..=varargs_index.min(filled.len().saturating_sub(1)) {
                if !matches!(meta.params[idx].kind, uir::ParamKind::Args) {
                    filled[idx] = true;
                }
            }
            return true;
        }

        false
    }

    pub(super) fn resolve_overload_by_union_expansion(
        &self,
        sigs: &[Type],
        metas: &[OverloadSigMeta],
        arg_types: &[Type],
        arg_is_starred: &[bool],
        named_kwarg_types: &[(String, Type)],
        prefer_varargs: bool,
    ) -> Option<Type> {
        let expanded = self.expand_union_arg_lists(arg_types)?;
        if expanded.len() <= 1 {
            return None;
        }

        let mut returns = Vec::new();
        for args in expanded {
            let mut matched = None;
            for (idx, sig) in sigs.iter().enumerate() {
                let meta = metas.get(idx).cloned();
                if prefer_varargs && meta.as_ref().is_some_and(|m| !m.has_varargs) {
                    continue;
                }
                if self.overload_signature_matches(sig, meta, &args, arg_is_starred, named_kwarg_types) {
                    if let Type::Fun { ret, .. } = sig {
                        matched = Some(ret.as_ref().clone());
                        break;
                    }
                }
            }
            let ret = matched?;
            if !returns.iter().any(|existing| Self::types_match(existing, &ret)) {
                returns.push(ret);
            }
        }

        match returns.len() {
            0 => None,
            1 => returns.into_iter().next(),
            _ => Some(Type::Union(returns)),
        }
    }

    pub(super) fn expand_union_arg_lists(&self, arg_types: &[Type]) -> Option<Vec<Vec<Type>>> {
        let mut expanded: Vec<Vec<Type>> = vec![Vec::new()];
        let mut saw_expansion = false;

        for arg in arg_types {
            let choices = self.expand_materializations(&self.subst.resolve_type(arg), 16)?;
            if choices.len() > 1 {
                saw_expansion = true;
            }

            let next_size = expanded.len().checked_mul(choices.len())?;
            if next_size > 16 {
                return None;
            }

            let mut next = Vec::with_capacity(next_size);
            for prefix in expanded {
                for choice in &choices {
                    let mut combo = prefix.clone();
                    combo.push(choice.clone());
                    next.push(combo);
                }
            }
            expanded = next;
        }

        if saw_expansion { Some(expanded) } else { None }
    }

    pub(super) fn expand_materializations(&self, ty: &Type, budget: usize) -> Option<Vec<Type>> {
        if budget == 0 {
            return None;
        }
        match self.subst.resolve_type(ty) {
            Type::Union(members) => {
                let mut out = Vec::new();
                for member in members {
                    let mats = self.expand_materializations(&member, budget.saturating_sub(out.len()))?;
                    for mat in mats {
                        if !out.iter().any(|existing| Self::types_match(existing, &mat)) {
                            out.push(mat);
                            if out.len() > budget {
                                return None;
                            }
                        }
                    }
                }
                Some(out)
            }
            Type::Tuple(items) => {
                let mut combos: Vec<Vec<Type>> = vec![Vec::new()];
                let mut expanded_any = false;
                for item in &items {
                    let mats = self.expand_materializations(item, budget)?;
                    if mats.len() > 1 {
                        expanded_any = true;
                    }
                    let next_size = combos.len().checked_mul(mats.len())?;
                    if next_size > budget {
                        return None;
                    }
                    let mut next = Vec::with_capacity(next_size);
                    for prefix in combos {
                        for mat in &mats {
                            let mut combo = prefix.clone();
                            combo.push(mat.clone());
                            next.push(combo);
                        }
                    }
                    combos = next;
                }
                if expanded_any {
                    Some(combos.into_iter().map(Type::Tuple).collect())
                } else {
                    Some(vec![Type::Tuple(items)])
                }
            }
            Type::TypeType(inner) => {
                let mats = self.expand_materializations(&inner, budget)?;
                if mats.len() > 1 {
                    Some(mats.into_iter().map(|mat| Type::TypeType(Box::new(mat))).collect())
                } else {
                    Some(vec![Type::TypeType(inner)])
                }
            }
            other => Some(vec![other]),
        }
    }
}
