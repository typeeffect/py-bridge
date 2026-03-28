use super::*;

impl Checker {
    pub(super) fn check_kwargs_unpack_typedict_call(
        &mut self,
        function_name: &str,
        td_name: &str,
        positional_arg_count: usize,
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) {
        let Some(td_fields) = self.collect_typeddict_fields(td_name) else {
            return;
        };
        let extra_items = self.collect_typeddict_extra_items(td_name);
        let mut seen = HashSet::new();
        let mut saw_unpack = false;
        if let Some(meta) = self.function_meta.get(function_name) {
            let mut remaining = positional_arg_count;
            for param in &meta.params {
                if remaining == 0 {
                    break;
                }
                match param.kind {
                    uir::ParamKind::Positional => {
                        if let Some(name) = &param.name {
                            seen.insert(name.clone());
                        }
                        remaining -= 1;
                    }
                    uir::ParamKind::PositionalOnly => {
                        remaining -= 1;
                    }
                    uir::ParamKind::Args => {
                        break;
                    }
                    uir::ParamKind::KeywordOnly | uir::ParamKind::Kwargs => {}
                }
            }
        }
        for (kw_name, kw_ty) in named_kwarg_types {
            if kw_name == "**" {
                saw_unpack = true;
                let unpack_ty = self.subst.resolve_type(kw_ty);
                let unpack_td_name = match &unpack_ty {
                    Type::Record { name, .. }
                        if self.class_infos.get(name).is_some_and(|info| info.is_typeddict) =>
                    {
                        Some(name.clone())
                    }
                    _ => None,
                };
                if let Some(unpack_td_name) = unpack_td_name {
                    if let Some(unpack_fields) = self.collect_typeddict_fields(&unpack_td_name) {
                        for key_name in unpack_fields.keys() {
                            if seen.contains(key_name) {
                                self.errors.push(TypeError::other(
                                    format!("multiple values for argument '{}'", key_name),
                                    span,
                                ));
                                break;
                            }
                        }
                    }
                } else {
                    self.errors.push(TypeError::other(
                        "unpacked kwargs must be a TypedDict",
                        span,
                    ));
                }
                continue;
            }
            seen.insert(kw_name.clone());
            if let Some(field) = td_fields.get(kw_name) {
                let kw_resolved = self.subst.resolve_type(kw_ty);
                let field_resolved = self.subst.resolve_type(&field.ty);
                if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(kw_ty, &field.ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&field_resolved),
                        self.subst.display_type(&kw_resolved),
                        span,
                    ));
                }
                continue;
            }
            if let Some(extra_ty) = &extra_items {
                let kw_resolved = self.subst.resolve_type(kw_ty);
                let extra_resolved = self.subst.resolve_type(extra_ty);
                if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(extra_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(kw_ty, extra_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&extra_resolved),
                        self.subst.display_type(&kw_resolved),
                        span,
                    ));
                }
            } else {
                self.errors.push(TypeError::other(
                    format!("unrecognized item '{}'", kw_name),
                    span,
                ));
            }
        }
        if !saw_unpack {
            for (field_name, field) in &td_fields {
                if field.is_required && !seen.contains(field_name) {
                    self.errors.push(TypeError::other(
                        format!("missing required key '{}'", field_name),
                        span,
                    ));
                }
            }
        }
    }

    pub(super) fn infer_typeddict_get_call(
        &mut self,
        td_name: &str,
        args: &[Expr],
        span: Span,
    ) -> Result<Type, TypeError> {
        let td_fields = self.collect_typeddict_fields(td_name).unwrap_or_default();
        let extra_items = self.collect_typeddict_extra_items(td_name);

        match args {
            [key] => match &key.kind {
                ExprKind::Str(key_name) => {
                    if let Some(field) = td_fields.get(key_name) {
                        Ok(Type::Optional(Box::new(field.ty.clone())))
                    } else if let Some(extra_ty) = extra_items {
                        Ok(Type::Optional(Box::new(extra_ty)))
                    } else {
                        self.errors.push(TypeError::other(
                            format!("cannot access unknown key '{}' on TypedDict '{}'", key_name, td_name),
                            key.span,
                        ));
                        Ok(Type::Unknown)
                    }
                }
                _ => {
                    self.errors.push(TypeError::other(
                        "TypedDict keys must be string literals",
                        key.span,
                    ));
                    Ok(Type::Unknown)
                }
            },
            [key, default] => {
                let default_ty = self.infer_expr(default)?;
                match &key.kind {
                    ExprKind::Str(key_name) => {
                        if let Some(field) = td_fields.get(key_name) {
                            Ok(Self::combine_union(field.ty.clone(), default_ty))
                        } else if let Some(extra_ty) = extra_items {
                            Ok(Self::combine_union(extra_ty, default_ty))
                        } else {
                            self.errors.push(TypeError::other(
                                format!("cannot access unknown key '{}' on TypedDict '{}'", key_name, td_name),
                                key.span,
                            ));
                            Ok(default_ty)
                        }
                    }
                    _ => {
                        self.errors.push(TypeError::other(
                            "TypedDict keys must be string literals",
                            key.span,
                        ));
                        Ok(Type::Unknown)
                    }
                }
            }
            _ => Err(TypeError {
                kind: TypeErrorKind::ArityMismatch { expected: 1, got: args.len() },
                span,
            }),
        }
    }

    pub(super) fn combine_union(left: Type, right: Type) -> Type {
        if left == right {
            left
        } else {
            Type::Union(vec![left, right])
        }
    }
}
