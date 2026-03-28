use super::*;

impl Checker {
    fn bind_member_method_type(
        &self,
        member: &MemberInfo,
        member_ty: &Type,
        receiver_ty: &Type,
        drop_first_param: bool,
    ) -> Type {
        let rebound = self.rebind_member_self_type(member, member_ty, receiver_ty);
        match rebound {
            Type::Fun { params, effect, ret } if drop_first_param && !params.is_empty() => Type::Fun {
                params: params[1..].to_vec(),
                effect,
                ret,
            },
            other => other,
        }
    }

    pub(super) fn infer_member(
        &mut self,
        obj_ty: &Type,
        field: &str,
        span: Span,
    ) -> Result<Type, TypeError> {
        let resolved = self.subst.resolve_type(obj_ty);
        if matches!(field, "name" | "_name_") && self.type_is_enum_like(&resolved) {
            return Ok(Type::Str);
        }
        match &resolved {
            Type::Union(items) if matches!(field, "value" | "_value_") => {
                let mut member_tys = Vec::new();
                for item in items {
                    if !self.type_is_enum_like(item) {
                        return Ok(Type::Unknown);
                    }
                    let member_ty = self.infer_member(item, field, span)?;
                    if member_tys
                        .iter()
                        .any(|existing| Self::assert_type_equivalent(existing, &member_ty))
                    {
                        continue;
                    }
                    member_tys.push(member_ty);
                }
                return Ok(match member_tys.len() {
                    0 => Type::Unknown,
                    1 => member_tys.into_iter().next().unwrap(),
                    _ => Type::Union(member_tys),
                });
            }
            Type::Str | Type::LiteralString => match field {
                "upper" | "lower" | "strip" | "lstrip" | "rstrip" | "title" | "capitalize"
                | "swapcase" | "casefold" | "expandtabs" | "center" | "ljust" | "rjust"
                | "zfill" | "removeprefix" | "removesuffix" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Str),
                }),
                "join" => Ok(Type::Fun {
                    params: vec![Type::List(Box::new(Type::Str))],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Str),
                }),
                "partition" | "rpartition" => Ok(Type::Fun {
                    params: vec![Type::Str],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Tuple(vec![Type::Str, Type::Str, Type::Str])),
                }),
                "split" | "rsplit" | "splitlines" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::List(Box::new(Type::Str))),
                }),
                "startswith" | "endswith" | "isdigit" | "isalpha" | "isalnum" | "isspace"
                | "isupper" | "islower" | "istitle" | "isidentifier" | "isascii" | "isprintable" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Bool),
                }),
                "find" | "rfind" | "index" | "rindex" | "count" => Ok(Type::Fun {
                    params: vec![Type::Str],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Int),
                }),
                "translate" => Ok(Type::Fun {
                    params: vec![Type::Unknown],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Str),
                }),
                "format_map" => Ok(Type::Fun {
                    params: vec![Type::Unknown],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Str),
                }),
                "format" | "replace" | "encode" => Ok(Type::Unknown),
                _ => Err(TypeError::other(
                    format!("'str' has no attribute '{}'", field),
                    span,
                )),
            },

            Type::Int => match field {
                "bit_length" | "bit_count" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Int),
                }),
                "to_bytes" => Ok(Type::Fun {
                    params: vec![Type::Int, Type::Str],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Bytes),
                }),
                "conjugate" | "numerator" | "denominator" | "real" | "imag" => Ok(Type::Int),
                _ => Ok(Type::Unknown),
            },

            Type::Float => match field {
                "is_integer" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Bool),
                }),
                "conjugate" | "real" | "imag" => Ok(Type::Float),
                "as_integer_ratio" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Tuple(vec![Type::Int, Type::Int])),
                }),
                "numerator" | "denominator" => Err(TypeError::other(
                    format!("'float' has no attribute '{}'", field),
                    span,
                )),
                _ => Ok(Type::Unknown),
            },

            Type::Complex => match field {
                "conjugate" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Complex),
                }),
                "real" | "imag" => Ok(Type::Float),
                _ => Ok(Type::Unknown),
            },

            Type::List(inner) => match field {
                "append" | "insert" => Ok(Type::Fun {
                    params: vec![inner.as_ref().clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::None),
                }),
                "extend" => Ok(Type::Fun {
                    params: vec![Type::List(inner.clone())],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::None),
                }),
                "pop" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(inner.as_ref().clone()),
                }),
                "copy" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::List(inner.clone())),
                }),
                "sort" | "reverse" | "clear" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::None),
                }),
                "count" | "index" => Ok(Type::Fun {
                    params: vec![inner.as_ref().clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Int),
                }),
                "remove" => Ok(Type::Fun {
                    params: vec![inner.as_ref().clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::None),
                }),
                _ => Ok(Type::Unknown),
            },

            Type::Dict(key, val) => match field {
                "keys" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::List(key.clone())),
                }),
                "values" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::List(val.clone())),
                }),
                "items" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::List(Box::new(Type::Tuple(vec![
                        key.as_ref().clone(),
                        val.as_ref().clone(),
                    ])))),
                }),
                "get" => Ok(Type::Unknown),
                "pop" => Ok(Type::Fun {
                    params: vec![key.as_ref().clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(val.as_ref().clone()),
                }),
                "update" | "clear" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::None),
                }),
                "copy" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Dict(key.clone(), val.clone())),
                }),
                "setdefault" => Ok(Type::Fun {
                    params: vec![key.as_ref().clone(), val.as_ref().clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(val.as_ref().clone()),
                }),
                _ => Ok(Type::Unknown),
            },

            Type::Set(inner) => match field {
                "add" | "discard" | "remove" => Ok(Type::Fun {
                    params: vec![inner.as_ref().clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::None),
                }),
                "pop" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(inner.as_ref().clone()),
                }),
                "clear" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::None),
                }),
                "copy" => Ok(Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Set(inner.clone())),
                }),
                "union" | "intersection" | "difference" | "symmetric_difference" => Ok(Type::Fun {
                    params: vec![Type::Set(inner.clone())],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Set(inner.clone())),
                }),
                "issubset" | "issuperset" | "isdisjoint" => Ok(Type::Fun {
                    params: vec![Type::Set(inner.clone())],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Bool),
                }),
                "update" | "intersection_update" | "difference_update" | "symmetric_difference_update" => {
                    Ok(Type::Fun {
                        params: vec![Type::Set(inner.clone())],
                        effect: EffectRow::Empty,
                        ret: Box::new(Type::None),
                    })
                }
                _ => Ok(Type::Unknown),
            },

            Type::TypeType(inner) => {
                let inner = self.subst.resolve_type(inner);
                if let Type::Var(id) = &inner
                    && let Some(bound) = self.type_var_defs.get(id).and_then(|def| def.upper_bound.as_deref())
                {
                    let bound = self.subst.resolve_type(bound);
                    if !matches!(bound, Type::Unknown | Type::Var(_)) {
                        return self.infer_member(&Type::TypeType(Box::new(bound)), field, span);
                    }
                }
                match field {
                    "__name__" => Ok(Type::Str),
                    "__module__" | "__qualname__" => Ok(Type::Str),
                    "__doc__" => Ok(Type::Optional(Box::new(Type::Str))),
                    "__dict__" | "__annotations__" | "__members__" => Ok(Type::Dict(
                        Box::new(Type::Str),
                        Box::new(Type::Any),
                    )),
                    "__mro__" => Ok(Type::TupleVar(Box::new(Type::TypeType(Box::new(Type::Any))))),
                    "__bases__" => Ok(Type::TupleVar(Box::new(Type::TypeType(Box::new(Type::Any))))),
                    "__new__" => Ok(Type::Fun {
                        params: vec![Type::TypeType(Box::new(Type::Any))],
                        effect: EffectRow::Empty,
                        ret: Box::new(Type::Any),
                    }),
                    "__slots__" => {
                        if let Type::Record { name, .. } = &inner {
                            if self.class_infos.get(name).and_then(|info| info.slots.as_ref()).is_some() {
                                Ok(Type::TupleVar(Box::new(Type::Str)))
                            } else {
                                Err(TypeError::other(
                                    format!(
                                        "cannot access attribute '{}' on {}",
                                        field,
                                        self.subst.display_type(&resolved),
                                    ),
                                    span,
                                ))
                            }
                        } else {
                            Err(TypeError::other(
                                format!(
                                    "cannot access attribute '{}' on {}",
                                    field,
                                    self.subst.display_type(&resolved),
                                ),
                                span,
                            ))
                        }
                    }
                    _ if matches!(inner, Type::Any) => Ok(Type::Any),
                    _ => {
                        if let Type::Record { name, fields } = &inner
                            && let Some(class_info) = self.class_infos.get(name)
                        {
                            if field == "__hash__"
                                && let Some(hashable) = self.dataclass_synthesized_hashability(name)
                            {
                                return Ok(if hashable {
                                    Type::Fun {
                                        params: vec![Type::Unknown],
                                        effect: EffectRow::Empty,
                                        ret: Box::new(Type::Int),
                                    }
                                } else {
                                    Type::None
                                });
                            }
                            let type_arg_map = self
                                .type_args_from_record_fields(fields)
                                .filter(|type_args| !type_args.is_empty())
                                .map(|type_args| self.specialization_type_arg_map(class_info, &type_args));
                            if let Some(member) = self.lookup_class_field_member(name, field) {
                                if !class_info.is_enum
                                    && !class_info.is_protocol
                                    && !class_info.is_dataclass
                                    && member.defined_in == *name
                                    && !member.is_classvar
                                    && !member.has_default
                                {
                                    return Err(TypeError::other(
                                        format!(
                                            "cannot access attribute '{}' on class object (instance attribute)",
                                            field
                                        ),
                                        span,
                                    ));
                                }
                                let member_ty = if let Some(type_arg_map) = type_arg_map.as_ref() {
                                    self.substitute_type_params(&member.ty, type_arg_map)
                                } else {
                                    member.ty.clone()
                                };
                                let member_ty = self.specialize_member_type_for_receiver(member, &member_ty, &inner);
                                return Ok(self.rebind_member_self_type(member, &member_ty, &inner));
                            }
                            if let Some(member) = class_info.methods.get(field) {
                                let member_ty = if let Some(type_arg_map) = type_arg_map.as_ref() {
                                    self.substitute_type_params(&member.ty, type_arg_map)
                                } else {
                                    member.ty.clone()
                                };
                                return Ok(self.bind_member_method_type(
                                    member,
                                    &member_ty,
                                    &inner,
                                    member.is_classmethod,
                                ));
                            }
                        }
                        Err(TypeError::other(
                            format!(
                                "cannot access attribute '{}' on {}",
                                field,
                                self.subst.display_type(&resolved),
                            ),
                            span,
                        ))
                    }
                }
            }

            Type::Record { name, fields, .. } => {
                if let Some(class_info) = self.class_infos.get(name) {
                    if field == "__hash__"
                        && let Some(hashable) = self.dataclass_synthesized_hashability(name)
                    {
                        return Ok(if hashable {
                            Type::Fun {
                                params: vec![],
                                effect: EffectRow::Empty,
                                ret: Box::new(Type::Int),
                            }
                        } else {
                            Type::None
                        });
                    }
                    if field == "__slots__" {
                        if class_info.slots.is_some() {
                            return Ok(Type::TupleVar(Box::new(Type::Str)));
                        } else {
                            return Err(TypeError::other(
                                format!("cannot access attribute '{}' on {}", field, name),
                                span,
                            ));
                        }
                    }
                    if class_info.is_typeddict {
                        match field {
                            "clear" => {
                                return Ok(Type::Fun {
                                    params: vec![],
                                    effect: EffectRow::Empty,
                                    ret: Box::new(Type::None),
                                });
                            }
                            "popitem" => {
                                if let Some(value_ty) = self.typeddict_mutable_dict_value_type(name) {
                                    return Ok(Type::Fun {
                                        params: vec![],
                                        effect: EffectRow::Empty,
                                        ret: Box::new(Type::Tuple(vec![Type::Str, value_ty])),
                                    });
                                }
                                return Ok(Type::Unknown);
                            }
                            "items" => {
                                let value_ty = self.typeddict_value_union_type(name).unwrap_or(Type::Unknown);
                                return Ok(Type::Fun {
                                    params: vec![],
                                    effect: EffectRow::Empty,
                                    ret: Box::new(Type::List(Box::new(Type::Tuple(vec![Type::Str, value_ty])))),
                                });
                            }
                            "values" => {
                                let value_ty = self.typeddict_value_union_type(name).unwrap_or(Type::Unknown);
                                return Ok(Type::Fun {
                                    params: vec![],
                                    effect: EffectRow::Empty,
                                    ret: Box::new(Type::List(Box::new(value_ty))),
                                });
                            }
                            "keys" => {
                                return Ok(Type::Fun {
                                    params: vec![],
                                    effect: EffectRow::Empty,
                                    ret: Box::new(Type::List(Box::new(Type::Str))),
                                });
                            }
                            "get" => {
                                return Ok(Type::Fun {
                                    params: vec![Type::Str, Type::Unknown],
                                    effect: EffectRow::Empty,
                                    ret: Box::new(Type::Unknown),
                                });
                            }
                            _ => {}
                        }
                    }
                    if let Some(member) = self.lookup_class_field_member(name, field)
                        && class_info.is_dataclass
                        && member.is_initvar
                    {
                        return Err(TypeError::other(
                            format!("cannot access attribute '{}' on dataclass instance (InitVar)", field),
                            span,
                        ));
                    }
                }
                for (fname, ty) in fields {
                    if fname == field {
                        return Ok(ty.clone());
                    }
                }
                if let Some(class_info) = self.class_infos.get(name) {
                    let type_arg_map = self
                        .type_args_from_record_fields(fields)
                        .filter(|type_args| !type_args.is_empty())
                        .map(|type_args| self.specialization_type_arg_map(class_info, &type_args));
                    if let Some(member) = self.lookup_class_field_member(name, field) {
                        let member = member.clone();
                        if member.is_deprecated {
                            self.errors.push(TypeError::other(
                                format!("use of deprecated attribute '{}.{}'", name, field),
                                span,
                            ));
                        }
                        let member_ty = if let Some(type_arg_map) = type_arg_map.as_ref() {
                            self.substitute_type_params(&member.ty, type_arg_map)
                        } else {
                            member.ty.clone()
                        };
                        let member_ty = self.specialize_member_type_for_receiver(&member, &member_ty, &resolved);
                        return Ok(self.rebind_member_self_type(&member, &member_ty, &resolved));
                    }
                    if let Some(member) = class_info.methods.get(field) {
                        if member.is_deprecated {
                            self.errors.push(TypeError::other(
                                format!("use of deprecated attribute '{}.{}'", name, field),
                                span,
                            ));
                        }
                        let member_ty = if let Some(type_arg_map) = type_arg_map.as_ref() {
                            self.substitute_type_params(&member.ty, type_arg_map)
                        } else {
                            member.ty.clone()
                        };
                        return Ok(self.bind_member_method_type(
                            member,
                            &member_ty,
                            &resolved,
                            !member.is_static,
                        ));
                    }
                    if class_info.is_protocol {
                        return Err(TypeError::other(
                            format!("cannot access attribute '{}' on {}", field, name),
                            span,
                        ));
                    }
                }
                if let Some(methods) = self.class_methods.get(name)
                    && methods.contains(&field.to_string())
                {
                    return Ok(Type::Unknown);
                }
                Ok(Type::Unknown)
            }

            Type::ValueObject { base, .. } if field == "value" => Ok(base.as_ref().clone()),
            Type::Tensor(dims) if field == "T" => {
                if dims.len() == 2 {
                    Ok(Type::Tensor(vec![dims[1].clone(), dims[0].clone()]))
                } else {
                    Ok(resolved.clone())
                }
            }
            Type::Tensor(_) if field == "shape" => Ok(Type::Tuple(vec![Type::Int])),
            Type::Tensor(_) if field == "dtype" => Ok(Type::Unknown),
            Type::Unknown => Ok(Type::Unknown),
            Type::Any => Ok(Type::Any),
            Type::Never => Ok(Type::Never),
            Type::Var(id) => {
                if let Some(bound) = self
                    .type_var_defs
                    .get(id)
                    .and_then(|def| def.upper_bound.as_deref())
                    .cloned()
                {
                    return self.infer_member(&bound, field, span);
                }
                Ok(Type::Var(self.fresh.fresh_type_var()))
            }
            _ => Ok(Type::Unknown),
        }
    }
}
