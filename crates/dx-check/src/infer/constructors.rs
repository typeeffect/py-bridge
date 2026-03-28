use super::*;

impl Checker {
    pub(super) fn synthesized_constructor_callable_type(
        &self,
        name: &str,
        class_info: &ClassInfo,
    ) -> Option<Type> {
        let ret_instance = self.constructor_result_type(name, class_info);
        let type_arg_map: HashMap<TypeVarId, Type> = class_info
            .type_params
            .iter()
            .map(|tp| (tp.id, Type::Var(tp.id)))
            .collect();
        if let Some(metaclass_name) = &class_info.metaclass_name {
            if let Some(meta_info) = self.class_infos.get(metaclass_name) {
                let informative_meta_call = !meta_info.explicit_call_params.is_empty()
                    || meta_info
                        .explicit_call_param_kinds
                        .iter()
                        .any(|kind| !matches!(kind, ParamKind::Args | ParamKind::Kwargs));
                if meta_info.has_explicit_call
                    && (!meta_info.explicit_call_returns_instance || informative_meta_call)
                {
                    let ret = if meta_info.explicit_call_returns_instance {
                        self.specialized_constructor_result_type(name, class_info, &type_arg_map, None)
                    } else if let Some(ret_ty) = &meta_info.explicit_call_return {
                        self.substitute_type_params(ret_ty, &type_arg_map)
                    } else {
                        Type::Unknown
                    };
                    return Some(Type::Fun {
                        params: self.mark_constructor_callable_params(
                            self.normalized_callable_params(
                                &meta_info.explicit_call_params,
                                &meta_info.explicit_call_param_kinds,
                                meta_info.explicit_call_has_varargs,
                                meta_info.explicit_call_has_varkwargs,
                                &type_arg_map,
                            ),
                            &self.normalized_callable_param_names(
                                &meta_info.explicit_call_param_names,
                                &meta_info.explicit_call_param_kinds,
                            ),
                        ),
                        effect: EffectRow::Empty,
                        ret: Box::new(ret),
                    });
                }
            }
        }
        let informative_meta_call = !class_info.explicit_call_params.is_empty()
            || class_info
                .explicit_call_param_kinds
                .iter()
                .any(|kind| !matches!(kind, ParamKind::Args | ParamKind::Kwargs));
        if class_info.has_explicit_call
            && (!class_info.explicit_call_returns_instance || informative_meta_call)
        {
            let ret = if class_info.explicit_call_returns_instance {
                self.specialized_constructor_result_type(name, class_info, &type_arg_map, None)
            } else if let Some(ret_ty) = &class_info.explicit_call_return {
                self.substitute_type_params(ret_ty, &type_arg_map)
            } else {
                Type::Unknown
            };
            return Some(Type::Fun {
                params: self.mark_constructor_callable_params(
                    self.normalized_callable_params(
                        &class_info.explicit_call_params,
                        &class_info.explicit_call_param_kinds,
                        class_info.explicit_call_has_varargs,
                        class_info.explicit_call_has_varkwargs,
                        &type_arg_map,
                    ),
                    &self.normalized_callable_param_names(
                        &class_info.explicit_call_param_names,
                        &class_info.explicit_call_param_kinds,
                    ),
                ),
                effect: EffectRow::Empty,
                ret: Box::new(ret),
            });
        }
        if class_info.has_explicit_new {
            if !class_info.explicit_new_returns_instance {
                let ret = class_info
                    .explicit_new_return
                    .as_ref()
                    .map(|ret_ty| self.substitute_type_params(ret_ty, &type_arg_map))
                    .unwrap_or(Type::Unknown);
                return Some(Type::Fun {
                    params: self.mark_constructor_callable_params(
                        self.normalized_callable_params(
                            &class_info.explicit_new_params,
                            &class_info.explicit_new_param_kinds,
                            class_info.explicit_new_has_varargs,
                            class_info.explicit_new_has_varkwargs,
                            &type_arg_map,
                        ),
                        &self.normalized_callable_param_names(
                            &class_info.explicit_new_param_names,
                            &class_info.explicit_new_param_kinds,
                        ),
                    ),
                    effect: EffectRow::Empty,
                    ret: Box::new(ret),
                });
            }
            if class_info.has_explicit_init {
                return Some(Type::Fun {
                    params: self.mark_constructor_callable_params(
                        self.normalized_callable_params(
                            &class_info.explicit_init_params,
                            &class_info.explicit_init_param_kinds,
                            class_info.explicit_init_has_varargs,
                            class_info.explicit_init_has_varkwargs,
                            &type_arg_map,
                        ),
                        &self.normalized_callable_param_names(
                            &class_info.explicit_init_param_names,
                            &class_info.explicit_init_param_kinds,
                        ),
                    ),
                    effect: EffectRow::Empty,
                    ret: Box::new(self.specialized_constructor_result_type(
                        name,
                        class_info,
                        &type_arg_map,
                        None,
                    )),
                });
            }
            return Some(Type::Fun {
                params: self.mark_constructor_callable_params(
                    self.normalized_callable_params(
                        &class_info.explicit_new_params,
                        &class_info.explicit_new_param_kinds,
                        class_info.explicit_new_has_varargs,
                        class_info.explicit_new_has_varkwargs,
                        &type_arg_map,
                    ),
                    &self.normalized_callable_param_names(
                        &class_info.explicit_new_param_names,
                        &class_info.explicit_new_param_kinds,
                    ),
                ),
                effect: EffectRow::Empty,
                ret: Box::new(self.specialized_constructor_result_type(
                    name,
                    class_info,
                    &type_arg_map,
                    None,
                )),
            });
        }
        if class_info.has_explicit_init {
            return Some(Type::Fun {
                params: self.mark_constructor_callable_params(
                    self.normalized_callable_params(
                        &class_info.explicit_init_params,
                        &class_info.explicit_init_param_kinds,
                        class_info.explicit_init_has_varargs,
                        class_info.explicit_init_has_varkwargs,
                        &type_arg_map,
                    ),
                    &self.normalized_callable_param_names(
                        &class_info.explicit_init_param_names,
                        &class_info.explicit_init_param_kinds,
                    ),
                ),
                effect: EffectRow::Empty,
                ret: Box::new(self.specialized_constructor_result_type(
                    name,
                    class_info,
                    &type_arg_map,
                    None,
                )),
            });
        }
        if self.class_uses_object_ctor(class_info) {
            return Some(Type::Fun {
                params: self.mark_constructor_callable_params(vec![], &[]),
                effect: EffectRow::Empty,
                ret: Box::new(ret_instance),
            });
        }
        None
    }

    pub(super) fn normalized_callable_params(
        &self,
        params: &[Type],
        kinds: &[ParamKind],
        has_varargs: bool,
        has_varkwargs: bool,
        type_arg_map: &HashMap<TypeVarId, Type>,
    ) -> Vec<Type> {
        let fixed: Vec<Type> = params
            .iter()
            .zip(kinds.iter())
            .filter_map(|(param, kind)| {
                if matches!(kind, ParamKind::Args | ParamKind::Kwargs) {
                    None
                } else {
                    Some(self.substitute_type_params(param, type_arg_map))
                }
            })
            .collect();
        if fixed.is_empty() && (has_varargs || has_varkwargs) {
            vec![Type::Unknown]
        } else {
            fixed
        }
    }

    pub(super) fn normalized_callable_param_names(
        &self,
        names: &[String],
        kinds: &[ParamKind],
    ) -> Vec<String> {
        names
            .iter()
            .zip(kinds.iter())
            .filter_map(|(name, kind)| {
                if matches!(kind, ParamKind::Args | ParamKind::Kwargs) {
                    None
                } else {
                    Some(name.clone())
                }
            })
            .collect()
    }

    pub(super) fn mark_constructor_callable_params(
        &self,
        mut params: Vec<Type>,
        param_names: &[String],
    ) -> Vec<Type> {
        let mut marker = "__dx_ctor__".to_string();
        if !param_names.is_empty() {
            marker.push('|');
            marker.push_str(&param_names.join(","));
        }
        let mut marked = vec![Type::Literal(LiteralValue::Str(marker))];
        marked.append(&mut params);
        marked
    }

    pub(super) fn constructor_result_type(&self, name: &str, class_info: &ClassInfo) -> Type {
        if let Some(typedef) = self.type_defs.get(name) {
            if let Some(base) = &typedef.base_type {
                return Type::ValueObject {
                    name: name.to_string(),
                    base: Box::new(base.clone()),
                };
            }
        }
        Type::Record {
            name: name.to_string(),
            fields: class_info
                .field_order
                .iter()
                .filter_map(|field_name| {
                    class_info.fields.get(field_name).and_then(|field| {
                        if class_info.is_dataclass && field.is_initvar {
                            None
                        } else {
                            Some((field_name.clone(), field.ty.clone()))
                        }
                    })
                })
                .collect(),
        }
    }

    pub(super) fn specialized_constructor_result_type(
        &self,
        name: &str,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        explicit_type_args: Option<&[Type]>,
    ) -> Type {
        let base = self.constructor_result_type(name, class_info);
        let specialized = self.substitute_type_params(&base, type_arg_map);
        match specialized {
            Type::Record { name, mut fields } => {
                let inferred_type_args = explicit_type_args
                    .map(|type_args| type_args.to_vec())
                    .or_else(|| self.inferred_constructor_type_args(class_info, type_arg_map));
                if let Some(type_args) = inferred_type_args {
                    if !type_args.is_empty() {
                        fields.push(("__type_args__".to_string(), Type::Tuple(type_args)));
                    }
                }
                Type::Record { name, fields }
            }
            other => other,
        }
    }

    pub(super) fn inferred_constructor_type_args(
        &self,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
    ) -> Option<Vec<Type>> {
        if class_info.type_params.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(class_info.type_params.len());
        for tp in &class_info.type_params {
            let ty = self.subst.resolve_type(type_arg_map.get(&tp.id)?);
            if matches!(ty, Type::Unknown | Type::Var(_)) {
                return None;
            }
            match (tp.kind, ty) {
                (TypeVarKind::TypeVarTuple, Type::Tuple(items)) => out.extend(items),
                (TypeVarKind::TypeVarTuple, other) => out.push(other),
                (_, other) => out.push(other),
            }
        }
        Some(out)
    }
}
