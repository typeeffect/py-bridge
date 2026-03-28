use super::*;

impl Checker {
    fn runtime_subscription_arg_count(index: &Expr) -> usize {
        match &index.kind {
            ExprKind::Tuple(items) => items.len(),
            _ => 1,
        }
    }

    fn runtime_subscription_args<'a>(index: &'a Expr) -> Vec<&'a Expr> {
        match &index.kind {
            ExprKind::Tuple(items) => items.iter().collect(),
            _ => vec![index],
        }
    }

    fn runtime_mapping_key_type_from_record_lineage(&self, ty: &Type) -> Option<Type> {
        fn mapping_key_from_candidate(this: &Checker, candidate: &Type) -> Option<Type> {
            match this.subst.resolve_type(candidate) {
                Type::Mapping(key, _) | Type::Dict(key, _) => Some(*key),
                Type::Record { name, fields } if matches!(name.as_str(), "Mapping" | "MutableMapping") => {
                    let args = this.type_args_from_record_fields(&fields)?;
                    (args.len() == 2).then(|| args[0].clone())
                }
                _ => None,
            }
        }

        if !matches!(self.subst.resolve_type(ty), Type::Record { .. }) {
            return None;
        }

        self.specialized_record_lineage_types(ty)
            .into_iter()
            .find_map(|candidate| mapping_key_from_candidate(self, &candidate))
    }

    pub(super) fn infer_index_expr(
        &mut self,
        expr: &Expr,
        obj: &Expr,
        index: &Expr,
    ) -> Result<Type, TypeError> {
        if self.expr_is_annotated_type_value(expr) {
            return Ok(self.runtime_annotated_value_type(expr));
        }
        if let ExprKind::Ident(enum_name) = &obj.kind
            && self.class_infos.get(enum_name).is_some_and(|info| info.is_enum)
            && let ExprKind::Str(member_name) = &index.kind
        {
            if self
                .class_infos
                .get(enum_name)
                .and_then(|info| info.fields.get(member_name))
                .is_some()
            {
                return Ok(Type::Record {
                    name: enum_name.clone(),
                    fields: vec![],
                });
            }
            return Err(TypeError::other(
                format!("cannot access unknown enum member '{}.{}'", enum_name, member_name),
                expr.span,
            ));
        }
        if let ExprKind::Ident(name) = &obj.kind {
            let arg_count = Self::runtime_subscription_arg_count(index);
            let arg_exprs = Self::runtime_subscription_args(index);
            let alias_is_runtime_generic_ref = self
                .type_alias_types
                .get(name)
                .is_some_and(|alias_ty| match self.subst.resolve_type(alias_ty) {
                    Type::Record { ref name, ref fields } if fields.is_empty() => {
                        matches!(name.as_str(), "list" | "dict" | "tuple" | "set" | "frozenset" | "type")
                            || self.generic_param_count.get(name).copied().unwrap_or(0) > 0
                    }
                    Type::TypeType(inner) => match inner.as_ref() {
                        Type::Record { name, fields } => {
                            fields.is_empty()
                                && (matches!(name.as_str(), "list" | "dict" | "tuple" | "set" | "frozenset" | "type")
                                    || self.generic_param_count.get(name).copied().unwrap_or(0) > 0)
                        }
                        _ => false,
                    },
                    _ => false,
                });
            if self.specialized_aliases.contains(name.as_str())
                && arg_count > 0
                && !alias_is_runtime_generic_ref
            {
                return Err(TypeError::other(
                    format!("type '{}' is not generic and cannot be parameterized", name),
                    expr.span,
                ));
            }
            if let Some(params) = self.alias_type_params.get(name) {
                let min_required = params
                    .iter()
                    .filter(|param| {
                        !matches!(param.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec)
                            && param.default.is_none()
                    })
                    .count();
                if arg_count < min_required {
                    return Err(TypeError::other(
                        format!(
                            "too few type arguments for '{}' (expected at least {}, got {})",
                            name, min_required, arg_count
                        ),
                        expr.span,
                    ));
                }
                let has_variadic = params.iter().any(|param| {
                    matches!(param.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec)
                });
                if !has_variadic && arg_count > params.len() && !params.is_empty() {
                    return Err(TypeError::other(
                        format!(
                            "too many type arguments for '{}' (expected {}, got {})",
                            name,
                            params.len(),
                            arg_count
                        ),
                        expr.span,
                    ));
                }
                let mut arg_index = 0usize;
                let mut saw_typevartuple = false;
                for (param_index, param_def) in params.iter().enumerate() {
                    match param_def.kind {
                        TypeVarKind::ParamSpec => {
                            if arg_index < arg_exprs.len() {
                                arg_index += 1;
                            }
                        }
                        TypeVarKind::TypeVarTuple => {
                            saw_typevartuple = true;
                            let trailing_required = params[param_index + 1..]
                                .iter()
                                .filter(|param| {
                                    !matches!(param.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec)
                                        && param.default.is_none()
                                })
                                .count();
                            arg_index = arg_exprs.len().saturating_sub(trailing_required);
                        }
                        _ => {
                            let Some(arg_expr) = arg_exprs.get(arg_index) else {
                                continue;
                            };
                            if matches!(arg_expr.kind, ExprKind::Starred(_)) && !saw_typevartuple {
                                return Err(TypeError::other(
                                    format!(
                                        "cannot unpack TypeVarTuple into regular type parameter '{}' for '{}'",
                                        param_def.name, name
                                    ),
                                    arg_expr.span,
                                ));
                            }
                            arg_index += 1;
                        }
                    }
                }
            }
            if let Some(class_info) = self.class_infos.get(name) {
                let max_args = self
                    .generic_param_count
                    .get(name)
                    .copied()
                    .unwrap_or(class_info.type_params.len());
                let has_variadic = class_info.type_params.iter().any(|param| {
                    matches!(param.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec)
                });
                if max_args == 0 && arg_count > 0 {
                    return Err(TypeError::other(
                        format!("type '{}' is not generic and cannot be parameterized", name),
                        expr.span,
                    ));
                }
                if !has_variadic && max_args > 0 && arg_count > max_args {
                    return Err(TypeError::other(
                        format!(
                            "too many type arguments for '{}' (expected {}, got {})",
                            name,
                            max_args,
                            arg_count
                        ),
                        expr.span,
                    ));
                }
            }
        }
        let obj_ty = self.infer_expr(obj)?;
        let idx_ty = self.infer_expr(index)?;
        if let Type::Record { name, .. } = self.subst.resolve_type(&obj_ty) {
            let qualified = format!("{name}.__getitem__");
            if !self.is_slice_index(index)
                && let Some(sigs) = self.overloads.get(&qualified).cloned()
            {
                let metas = self.overload_meta.get(&qualified).cloned().unwrap_or_default();
                for (idx, sig) in sigs.iter().enumerate() {
                    let meta = metas.get(idx).cloned();
                    let is_bound_instance_method = meta
                        .as_ref()
                        .and_then(|m| m.params.first())
                        .and_then(|param| param.name.as_deref())
                        == Some("self");
                    let bound_sig = match (sig, is_bound_instance_method) {
                        (Type::Fun { params, effect, ret }, true) if !params.is_empty() => Type::Fun {
                            params: params[1..].to_vec(),
                            effect: effect.clone(),
                            ret: ret.clone(),
                        },
                        _ => sig.clone(),
                    };
                    let bound_meta = match (meta, is_bound_instance_method) {
                        (Some(meta), true) => Some(OverloadSigMeta {
                            min_arity: meta.min_arity.saturating_sub(1),
                            max_arity: meta.max_arity.map(|arity| arity.saturating_sub(1)),
                            has_varargs: meta.has_varargs,
                            has_varkwargs: meta.has_varkwargs,
                            varargs_index: meta.varargs_index.map(|index| index.saturating_sub(1)),
                            params: meta.params.into_iter().skip(1).collect(),
                            generator_sig: meta.generator_sig,
                            is_deprecated: meta.is_deprecated,
                        }),
                        (meta, _) => meta,
                    };
                    if self.overload_signature_matches(
                        &bound_sig,
                        bound_meta,
                        std::slice::from_ref(&idx_ty),
                        &[false],
                        &[],
                    ) {
                        if let Type::Fun { ret, .. } = &bound_sig {
                            return Ok(ret.as_ref().clone());
                        }
                    }
                }
                return Err(TypeError::other("no matching overload", expr.span));
            }
            if !self.is_slice_index(index)
                && let Some(member) = self.lookup_class_method_member(&name, "__getitem__").cloned()
            {
                let qualified = format!("{}.__getitem__", member.defined_in);
                let meta = self.method_meta.get(&qualified).cloned();
                let member_ty = if let Type::Record { fields, .. } = self.subst.resolve_type(&obj_ty) {
                    let type_arg_map = self
                        .class_infos
                        .get(&name)
                        .and_then(|class_info| {
                            self.type_args_from_record_fields(&fields)
                                .filter(|type_args| !type_args.is_empty())
                                .map(|type_args| self.specialization_type_arg_map(class_info, &type_args))
                        });
                    if let Some(type_arg_map) = type_arg_map.as_ref() {
                        self.substitute_type_params(&member.ty, type_arg_map)
                    } else {
                        member.ty.clone()
                    }
                } else {
                    member.ty.clone()
                };
                let bound_sig = match self.rebind_member_self_type(&member, &member_ty, &obj_ty) {
                    Type::Fun { params, effect, ret } if !member.is_static && !params.is_empty() => {
                        Type::Fun {
                            params: params[1..].to_vec(),
                            effect,
                            ret,
                        }
                    }
                    other => other,
                };
                let bound_meta = match (meta, !member.is_static) {
                    (Some(meta), true) => Some(OverloadSigMeta {
                        min_arity: meta.min_arity.saturating_sub(1),
                        max_arity: meta.max_arity.map(|arity| arity.saturating_sub(1)),
                        has_varargs: meta.has_varargs,
                        has_varkwargs: meta.has_varkwargs,
                        varargs_index: meta.varargs_index.map(|index| index.saturating_sub(1)),
                        params: meta.params.into_iter().skip(1).collect(),
                        generator_sig: meta.generator_sig,
                        is_deprecated: meta.is_deprecated,
                    }),
                    (meta, _) => meta,
                };
                if self.overload_signature_matches(
                    &bound_sig,
                    bound_meta,
                    std::slice::from_ref(&idx_ty),
                    &[false],
                    &[],
                ) {
                    if let Type::Fun { ret, .. } = &bound_sig {
                        return Ok(ret.as_ref().clone());
                    }
                }
            }
            if !self.is_slice_index(index)
                && let Some(expected_key_ty) = self.runtime_mapping_key_type_from_record_lineage(&obj_ty)
            {
                let expected_resolved = self.subst.resolve_type(&expected_key_ty);
                let actual_resolved = self.subst.resolve_type(&idx_ty);
                if !matches!(expected_resolved, Type::Any | Type::Unknown | Type::Var(_))
                    && !matches!(actual_resolved, Type::Any | Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(&idx_ty, &expected_key_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&expected_resolved),
                        self.subst.display_type(&actual_resolved),
                        expr.span,
                    ));
                }
            }
        }
        if self.is_slice_index(index) {
            Ok(obj_ty)
        } else if let Type::Record { name, .. } = self.subst.resolve_type(&obj_ty) {
            if self.class_infos.get(&name).is_some_and(|info| info.is_typeddict) {
                if let Some(key_names) = self.typeddict_key_literals(index) {
                    if let Some(td_fields) = self.collect_typeddict_fields(&name) {
                        let mut resolved_ty: Option<Type> = None;
                        for key_name in key_names {
                            if let Some(field) = td_fields.get(&key_name) {
                                if !field.is_required
                                    && matches!(&obj.kind, ExprKind::Ident(binding_name)
                                        if self.kwargs_unpack_param_scopes.iter().rev().any(|scope| scope.contains(binding_name))
                                            && !self.typeddict_key_known_present(binding_name, &key_name))
                                {
                                    return Err(TypeError::other(
                                        format!("key '{}' may not be present", key_name),
                                        expr.span,
                                    ));
                                }
                                resolved_ty = Some(match resolved_ty {
                                    Some(current) => Self::combine_union(current, field.ty.clone()),
                                    None => field.ty.clone(),
                                });
                            } else if let Some(extra_ty) = self.collect_typeddict_extra_items(&name) {
                                resolved_ty = Some(match resolved_ty {
                                    Some(current) => Self::combine_union(current, extra_ty.clone()),
                                    None => extra_ty,
                                });
                            } else {
                                return Err(TypeError::other(
                                    format!("cannot access unknown key '{}' on TypedDict '{}'", key_name, name),
                                    expr.span,
                                ));
                            }
                        }
                        if let Some(resolved_ty) = resolved_ty {
                            return Ok(resolved_ty);
                        }
                    }
                }
                return Err(TypeError::other(
                    "TypedDict keys must be string literals",
                    index.span,
                ));
            }
            if let Type::Tuple(items) = self.subst.resolve_type(&obj_ty) {
                if let Some(idx) = self.literal_tuple_index_from_expr_type(index, &idx_ty) {
                    if let Some(normalized) = Self::normalize_tuple_index(idx, items.len()) {
                        return Ok(items[normalized].clone());
                    } else {
                        return Err(TypeError::other("tuple index out of range", expr.span));
                    }
                }
                return Ok(self.element_type(&obj_ty));
            }
            if let Some(items) = self.namedtuple_items(&obj_ty) {
                if let Some(idx) = self.literal_tuple_index_from_expr_type(index, &idx_ty) {
                    if let Some(normalized) = Self::normalize_tuple_index(idx, items.len()) {
                        Ok(items[normalized].clone())
                    } else {
                        Err(TypeError::other("tuple index out of range", expr.span))
                    }
                } else {
                    Ok(self.element_type(&obj_ty))
                }
            } else {
                Ok(self.element_type(&obj_ty))
            }
        } else if let Type::Tuple(items) = self.subst.resolve_type(&obj_ty) {
            if let Some(idx) = self.literal_tuple_index_from_expr_type(index, &idx_ty) {
                if let Some(normalized) = Self::normalize_tuple_index(idx, items.len()) {
                    Ok(items[normalized].clone())
                } else {
                    Err(TypeError::other("tuple index out of range", expr.span))
                }
            } else {
                Ok(self.element_type(&obj_ty))
            }
        } else if let Some(items) = self.namedtuple_items(&obj_ty) {
            if let Some(idx) = self.literal_tuple_index_from_expr_type(index, &idx_ty) {
                if let Some(normalized) = Self::normalize_tuple_index(idx, items.len()) {
                    Ok(items[normalized].clone())
                } else {
                    Err(TypeError::other("tuple index out of range", expr.span))
                }
            } else {
                Ok(self.element_type(&obj_ty))
            }
        } else {
            Ok(self.element_type(&obj_ty))
        }
    }
}
