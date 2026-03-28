use super::*;

impl Checker {
    fn collect_constructor_variadic_ids(ty: &Type, out: &mut HashSet<TypeVarId>) {
        match ty {
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => Self::collect_constructor_variadic_ids(inner, out),
            Type::Dict(key, value) => {
                Self::collect_constructor_variadic_ids(key, out);
                Self::collect_constructor_variadic_ids(value, out);
            }
            Type::Tuple(items) | Type::Union(items) => {
                for item in items {
                    Self::collect_constructor_variadic_ids(item, out);
                }
            }
            Type::TupleShape(shape) => {
                for item in &shape.prefix {
                    Self::collect_constructor_variadic_ids(item, out);
                }
                for item in &shape.suffix {
                    Self::collect_constructor_variadic_ids(item, out);
                }
                match &shape.middle {
                    Some(TupleMiddle::Unbounded(inner)) => {
                        Self::collect_constructor_variadic_ids(inner, out);
                    }
                    Some(TupleMiddle::TypeVarTuple(id)) => {
                        out.insert(*id);
                    }
                    None => {}
                }
            }
            Type::Fun { params, ret, .. } => {
                for param in params {
                    Self::collect_constructor_variadic_ids(param, out);
                }
                Self::collect_constructor_variadic_ids(ret, out);
            }
            Type::Record { fields, .. } => {
                for (_, field_ty) in fields {
                    Self::collect_constructor_variadic_ids(field_ty, out);
                }
            }
            Type::ValueObject { base, .. } => Self::collect_constructor_variadic_ids(base, out),
            _ => {}
        }
    }

    fn collect_constructor_variadic_callable_conflict(
        &self,
        param: &Type,
        arg: &Type,
        variadic_ids: &HashSet<TypeVarId>,
        bindings: &mut HashMap<TypeVarId, Type>,
    ) -> Option<(Type, Type)> {
        fn capture_variadic_binding(
            this: &Checker,
            id: TypeVarId,
            captured: Type,
            bindings: &mut HashMap<TypeVarId, Type>,
        ) -> Option<(Type, Type)> {
            if let Some(bound) = bindings.get(&id) {
                if !this.repeated_generic_bindings_compatible(bound, &captured) {
                    return Some((bound.clone(), captured));
                }
            } else {
                bindings.insert(id, captured);
            }
            None
        }

        let param = self.subst.resolve_type(param);
        let arg = self.subst.resolve_type(arg);
        match (&param, &arg) {
            (
                Type::Fun { params: param_params, ret: param_ret, .. },
                Type::Fun { params: arg_params, ret: arg_ret, .. },
            ) if param_params.len() == 1 => {
                match &param_params[0] {
                    Type::Var(id) if variadic_ids.contains(id) => {
                        if let Some(conflict) = capture_variadic_binding(
                            self,
                            *id,
                            Type::Tuple(arg_params.clone()),
                            bindings,
                        ) {
                            return Some(conflict);
                        }
                    }
                    Type::TupleShape(TupleShape {
                        prefix,
                        middle: Some(TupleMiddle::TypeVarTuple(id)),
                        suffix,
                    }) if prefix.is_empty() && suffix.is_empty() && variadic_ids.contains(id) => {
                        if let Some(conflict) = capture_variadic_binding(
                            self,
                            *id,
                            Type::Tuple(arg_params.clone()),
                            bindings,
                        ) {
                            return Some(conflict);
                        }
                    }
                    _ => {}
                }
                self.collect_constructor_variadic_callable_conflict(
                    param_ret,
                    arg_ret,
                    variadic_ids,
                    bindings,
                )
            }
            (
                Type::TupleShape(TupleShape {
                    prefix,
                    middle: Some(TupleMiddle::TypeVarTuple(id)),
                    suffix,
                }),
                Type::Tuple(items),
            ) if prefix.is_empty() && suffix.is_empty() && variadic_ids.contains(id) => {
                capture_variadic_binding(self, *id, Type::Tuple(items.clone()), bindings)
            }
            (
                Type::TupleShape(TupleShape {
                    prefix,
                    middle: Some(TupleMiddle::TypeVarTuple(id)),
                    suffix,
                }),
                other,
            ) if prefix.is_empty() && suffix.is_empty() && variadic_ids.contains(id) => {
                capture_variadic_binding(self, *id, Type::Tuple(vec![other.clone()]), bindings)
            }
            _ => None,
        }
    }

    pub(super) fn infer_class_constructor_call(
        &mut self,
        name: &str,
        explicit_type_args: Option<&[Type]>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
        is_direct_class_symbol_call: bool,
    ) -> Result<Type, TypeError> {
        if let Some(class_info) = self.class_infos.get(name).cloned() {
            if is_direct_class_symbol_call && class_info.is_protocol {
                self.errors.push(TypeError::other(
                    format!("protocol '{}' cannot be instantiated", name),
                    span,
                ));
            }
            if self.class_has_unimplemented_protocol_obligations(name) {
                self.errors.push(TypeError::other(
                    format!("cannot instantiate abstract class '{}'", name),
                    span,
                ));
            }
            if class_info.is_typeddict {
                return self.infer_typeddict_ctor_call(
                    name,
                    &class_info,
                    positional_arg_types,
                    named_kwarg_types,
                    span,
                );
            }
            let type_arg_map = self.constructor_type_arg_map(
                &class_info,
                explicit_type_args,
                positional_arg_types,
                named_kwarg_types,
                span,
            );
            if let Some(meta_result) = self.infer_metaclass_call_result(
                name,
                &class_info,
                &type_arg_map,
                explicit_type_args,
                positional_arg_types,
                named_kwarg_types,
                span,
            ) {
                return Ok(meta_result);
            }
            if class_info.has_explicit_new {
                return self.infer_explicit_new_ctor_call(
                    name,
                    &class_info,
                    &type_arg_map,
                    explicit_type_args,
                    positional_arg_types,
                    named_kwarg_types,
                    span,
                );
            }
            if let Some(explicit_ctor) = self.infer_dataclass_explicit_init_ctor_call(
                name,
                &class_info,
                &type_arg_map,
                positional_arg_types,
                named_kwarg_types,
                span,
            ) {
                return explicit_ctor;
            }
            if class_info.has_explicit_init
                && !class_info.is_dataclass
                && self.should_use_explicit_init_constructor(&class_info, explicit_type_args)
            {
                return self.infer_explicit_init_ctor_call(
                    name,
                    &class_info,
                    &type_arg_map,
                    explicit_type_args,
                    positional_arg_types,
                    named_kwarg_types,
                    span,
                );
            }
            if class_info.dataclass_simple_ctor {
                return self.infer_simple_dataclass_ctor_call(
                    name,
                    &class_info,
                    &type_arg_map,
                    positional_arg_types,
                    named_kwarg_types,
                    span,
                );
            }
            if class_info.is_dataclass
                && !class_info.has_explicit_init
                && !class_info.has_explicit_new
                && class_info.bases.is_empty()
                && class_info.fields.values().any(|field| field.is_initvar)
            {
                return self.infer_simple_dataclass_ctor_call(
                    name,
                    &class_info,
                    &type_arg_map,
                    positional_arg_types,
                    named_kwarg_types,
                    span,
                );
            }
            if let Some(inherited_ctor) = self.infer_inherited_explicit_init_ctor_call(
                name,
                &class_info,
                &type_arg_map,
                explicit_type_args,
                positional_arg_types,
                named_kwarg_types,
                span,
            ) {
                return inherited_ctor;
            }
            if positional_arg_types.is_empty()
                && named_kwarg_types.is_empty()
                && !class_info.is_namedtuple
            {
                return Ok(self.specialized_constructor_result_type(
                    name,
                    &class_info,
                    &type_arg_map,
                    explicit_type_args,
                ));
            }
        }

        if let Some(result_ty) = self.infer_typedef_constructor_fallback(
            name,
            explicit_type_args,
            positional_arg_types,
            named_kwarg_types,
            span,
        ) {
            return Ok(result_ty);
        }

        // Fall through to normal call inference if this was not a recognized class constructor.
        let func_ty = self.infer_expr(&Expr {
            kind: ExprKind::Ident(name.to_string()),
            span,
        })?;
        let _ = func_ty;
        Ok(Type::Unknown)
    }

    pub(super) fn infer_typeddict_ctor_call(
        &mut self,
        name: &str,
        class_info: &ClassInfo,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Result<Type, TypeError> {
        if !positional_arg_types.is_empty() && !self.suppress_constructor_arity {
            self.errors.push(TypeError::arity(0, positional_arg_types.len(), span));
        }

        let fields = self.collect_typeddict_fields(name).unwrap_or_default();
        let extra_items = self.collect_typeddict_extra_items(name);
        let allows_extra_items = extra_items.as_ref().is_some_and(|ty| !matches!(self.subst.resolve_type(ty), Type::Never));

        let mut seen = HashSet::new();
        for (kw_name, kw_ty) in named_kwarg_types {
            if let Some(field) = fields.get(kw_name) {
                seen.insert(kw_name.clone());
                if !assignable::is_assignable(kw_ty, &field.ty, &self.subst, &self.hierarchy) {
                    let got = self.subst.resolve_type(kw_ty);
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&field.ty),
                        self.subst.display_type(&got),
                        span,
                    ));
                }
                continue;
            }

            if allows_extra_items {
                if let Some(extra_ty) = &extra_items {
                    if !assignable::is_assignable(kw_ty, extra_ty, &self.subst, &self.hierarchy) {
                        let got = self.subst.resolve_type(kw_ty);
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(extra_ty),
                            self.subst.display_type(&got),
                            span,
                        ));
                    }
                }
            } else {
                self.errors.push(TypeError::other(
                    format!("unrecognized item '{}'", kw_name),
                    span,
                ));
            }
        }

        for (field_name, field) in &fields {
            if field.is_required && !seen.contains(field_name) && field.include_in_init {
                self.errors.push(TypeError::other(
                    format!("missing required key '{}' for TypedDict '{}'", field_name, name),
                    span,
                ));
            }
        }

        Ok(Type::Record {
            name: class_info.name.clone(),
            fields: class_info.fields.iter().map(|(n, f)| (n.clone(), f.ty.clone())).collect(),
        })
    }

    pub(super) fn infer_explicit_init_ctor_call(
        &mut self,
        name: &str,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        explicit_type_args: Option<&[Type]>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Result<Type, TypeError> {
        let provisional_result_ty =
            self.specialized_constructor_result_type(name, class_info, type_arg_map, explicit_type_args);
        if let Some(expected_self_ty) = &class_info.explicit_init_self_type {
            let expected_self = self.substitute_type_params(expected_self_ty, type_arg_map);
            if Self::assert_type_supported(&expected_self)
                && !Self::assert_type_equivalent(&expected_self, &provisional_result_ty)
            {
                self.errors.push(TypeError::other(
                    format!("constructor '{}' cannot be specialized with these type arguments", name),
                    span,
                ));
            }
            if named_kwarg_types.is_empty() && positional_arg_types.len() == class_info.explicit_init_params.len() {
                let substituted_params: Vec<Type> = class_info
                    .explicit_init_params
                    .iter()
                    .map(|param| self.substitute_type_params(param, type_arg_map))
                    .collect();
                let mut repeated_params = Vec::with_capacity(substituted_params.len() + 1);
                repeated_params.push(expected_self.clone());
                repeated_params.extend(substituted_params);
                let mut repeated_args = Vec::with_capacity(positional_arg_types.len() + 1);
                repeated_args.push(provisional_result_ty.clone());
                repeated_args.extend(positional_arg_types.iter().cloned());
                self.check_repeated_generic_param_consistency(&repeated_params, &repeated_args, span);
            }
        }
        self.check_constructor_signature(
            &class_info.explicit_init_param_names,
            &class_info.explicit_init_params,
            &class_info.explicit_init_param_kinds,
            &class_info.explicit_init_param_has_default,
            class_info.explicit_init_min_arity,
            class_info.explicit_init_has_varargs,
            class_info.explicit_init_has_varkwargs,
            type_arg_map,
            positional_arg_types,
            named_kwarg_types,
            span,
        );
        Ok(self.specialized_constructor_result_type(
            name,
            class_info,
            type_arg_map,
            explicit_type_args,
        ))
    }

    pub(super) fn infer_inherited_explicit_init_ctor_call(
        &mut self,
        name: &str,
        class_info: &ClassInfo,
        subclass_type_arg_map: &HashMap<TypeVarId, Type>,
        explicit_type_args: Option<&[Type]>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Option<Result<Type, TypeError>> {
        if class_info.has_explicit_init || class_info.has_explicit_new || class_info.is_dataclass {
            return None;
        }
        let subclass_result_ty = self.specialized_constructor_result_type(
            name,
            class_info,
            subclass_type_arg_map,
            explicit_type_args,
        );
        for base_ty in &class_info.base_types {
            let Type::Record { name: base_name, fields } = self.subst.resolve_type(base_ty) else {
                continue;
            };
            let Some(base_info) = self.class_infos.get(&base_name).cloned() else {
                continue;
            };
            if !base_info.has_explicit_init {
                continue;
            }
            let mut base_type_arg_map = HashMap::new();
            for tp in &base_info.type_params {
                base_type_arg_map.insert(tp.id, Type::Var(self.fresh.fresh_type_var()));
            }
            if let Some(type_args) = self.type_args_from_record_fields(&fields) {
                for (tp, arg_ty) in base_info.type_params.iter().zip(type_args.iter()) {
                    base_type_arg_map.insert(tp.id, arg_ty.clone());
                }
            }
            let substituted_params: Vec<Type> = base_info.explicit_init_params.iter()
                .map(|param| {
                    let substituted = self.substitute_type_params(param, &base_type_arg_map);
                    self.rebind_inherited_constructor_self_type(&substituted, &base_name, &subclass_result_ty)
                })
                .collect();
            if !substituted_params.iter().all(|ty| self.type_has_no_unknowns_or_vars(ty)) {
                continue;
            }
            let rebound_self = base_info.explicit_init_self_type.as_ref().map(|ty| {
                let substituted = self.substitute_type_params(ty, &base_type_arg_map);
                self.rebind_inherited_constructor_self_type(&substituted, &base_name, &subclass_result_ty)
            });
            if let Some(expected_self) = rebound_self {
                if Self::assert_type_supported(&expected_self)
                    && !Self::assert_type_equivalent(&expected_self, &subclass_result_ty)
                {
                    self.errors.push(TypeError::other(
                        format!("constructor '{}' cannot be specialized with these type arguments", name),
                        span,
                    ));
                }
            }
            let empty_map = HashMap::new();
            self.check_constructor_signature(
                &base_info.explicit_init_param_names,
                &substituted_params,
                &base_info.explicit_init_param_kinds,
                &base_info.explicit_init_param_has_default,
                base_info.explicit_init_min_arity,
                base_info.explicit_init_has_varargs,
                base_info.explicit_init_has_varkwargs,
                &empty_map,
                positional_arg_types,
                named_kwarg_types,
                span,
            );
            return Some(Ok(subclass_result_ty));
        }
        None
    }

    pub(super) fn should_use_explicit_init_constructor(
        &self,
        class_info: &ClassInfo,
        explicit_type_args: Option<&[Type]>,
    ) -> bool {
        let allowed_var_ids: HashSet<TypeVarId> = class_info.type_params.iter().map(|tp| tp.id).collect();
        let params_are_supported = class_info.explicit_init_params.iter().all(|param| {
            self.type_uses_only_class_type_vars(param, &allowed_var_ids)
        }) && class_info.explicit_init_self_type.as_ref().is_none_or(|ty| {
            self.type_uses_only_class_type_vars(ty, &allowed_var_ids)
        });

        let simple_params = class_info
            .explicit_init_params
            .iter()
            .all(|param| self.type_is_simple_explicit_init_param(param));
        let unresolved_nominals = class_info
            .explicit_init_params
            .iter()
            .any(|param| self.type_contains_unresolved_constructor_nominal(param))
            || class_info
                .explicit_init_self_type
                .as_ref()
                .is_some_and(|ty| self.type_contains_unresolved_constructor_nominal(ty));
        let no_paramspec = !class_info
            .type_params
            .iter()
            .any(|tp| matches!(tp.kind, TypeVarKind::ParamSpec));
        let explicit_args_ok =
            explicit_type_args.is_none_or(|type_args| type_args.len() <= class_info.type_params.len());
        if class_info.type_params.is_empty() {
            return !unresolved_nominals;
        }
        params_are_supported && simple_params && !unresolved_nominals && no_paramspec && explicit_args_ok
    }

    pub(super) fn type_uses_only_class_type_vars(
        &self,
        ty: &Type,
        allowed_var_ids: &HashSet<TypeVarId>,
    ) -> bool {
        match ty {
            Type::Unknown => false,
            Type::Var(_) => true,
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => self.type_uses_only_class_type_vars(inner, allowed_var_ids),
            Type::Dict(key, value) => {
                self.type_uses_only_class_type_vars(key, allowed_var_ids)
                    && self.type_uses_only_class_type_vars(value, allowed_var_ids)
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().all(|item| self.type_uses_only_class_type_vars(item, allowed_var_ids))
            }
            Type::TupleShape(shape) => {
                shape.prefix
                    .iter()
                    .all(|item| self.type_uses_only_class_type_vars(item, allowed_var_ids))
                    && shape
                        .suffix
                        .iter()
                        .all(|item| self.type_uses_only_class_type_vars(item, allowed_var_ids))
                    && match &shape.middle {
                        None => true,
                        Some(TupleMiddle::Unbounded(inner)) => {
                            self.type_uses_only_class_type_vars(inner, allowed_var_ids)
                        }
                        Some(TupleMiddle::TypeVarTuple(_)) => true,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params.iter().all(|param| self.type_uses_only_class_type_vars(param, allowed_var_ids))
                    && self.type_uses_only_class_type_vars(ret, allowed_var_ids)
            }
            Type::Record { fields, .. } => fields.iter().all(|(_, field_ty)| {
                self.type_uses_only_class_type_vars(field_ty, allowed_var_ids)
            }),
            Type::ValueObject { base, .. } => self.type_uses_only_class_type_vars(base, allowed_var_ids),
            _ => true,
        }
    }

    pub(super) fn type_is_simple_explicit_init_param(&self, ty: &Type) -> bool {
        match ty {
            Type::Var(_)
            | Type::Int
            | Type::Float
            | Type::Bool
            | Type::Str
            | Type::Bytes
            | Type::None
            | Type::Any
            | Type::Never
            | Type::Literal(_)
            | Type::LiteralString => true,
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => self.type_is_simple_explicit_init_param(inner),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                self.type_is_simple_explicit_init_param(key)
                    && self.type_is_simple_explicit_init_param(value)
            }
            Type::Record { fields, .. } => fields.iter().all(|(_, field_ty)| self.type_is_simple_explicit_init_param(field_ty)),
            Type::ValueObject { base, .. } => self.type_is_simple_explicit_init_param(base),
            Type::Union(items) => items.iter().all(|item| self.type_is_simple_explicit_init_param(item)),
            Type::Tuple(items) => items.iter().all(|item| self.type_is_simple_explicit_init_param(item)),
            Type::TupleShape(shape) => {
                shape.prefix
                    .iter()
                    .all(|item| self.type_is_simple_explicit_init_param(item))
                    && shape
                        .suffix
                        .iter()
                        .all(|item| self.type_is_simple_explicit_init_param(item))
                    && match &shape.middle {
                        None => true,
                        Some(TupleMiddle::Unbounded(inner)) => {
                            self.type_is_simple_explicit_init_param(inner)
                        }
                        Some(TupleMiddle::TypeVarTuple(_)) => true,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params.iter().all(|param| self.type_is_simple_explicit_init_param(param))
                    && self.type_is_simple_explicit_init_param(ret)
            }
            _ => false,
        }
    }

    pub(super) fn type_has_no_unknowns_or_vars(&self, ty: &Type) -> bool {
        match ty {
            Type::Unknown | Type::Var(_) => false,
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => self.type_has_no_unknowns_or_vars(inner),
            Type::Dict(key, value) => {
                self.type_has_no_unknowns_or_vars(key) && self.type_has_no_unknowns_or_vars(value)
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().all(|item| self.type_has_no_unknowns_or_vars(item))
            }
            Type::Fun { params, ret, .. } => {
                params.iter().all(|param| self.type_has_no_unknowns_or_vars(param))
                    && self.type_has_no_unknowns_or_vars(ret)
            }
            Type::Record { fields, .. } => fields.iter().all(|(_, field_ty)| {
                self.type_has_no_unknowns_or_vars(field_ty)
            }),
            Type::ValueObject { base, .. } => self.type_has_no_unknowns_or_vars(base),
            _ => true,
        }
    }

    fn type_contains_unresolved_constructor_nominal(&self, ty: &Type) -> bool {
        match ty {
            Type::Record { name, fields } => {
                let is_known_nominal = self.class_infos.contains_key(name)
                    || self.type_defs.contains_key(name)
                    || self.type_alias_types.contains_key(name)
                    || matches!(name.as_str(), "object" | "slice");
                (!is_known_nominal && fields.is_empty())
                    || fields.iter().any(|(_, field_ty)| {
                        self.type_contains_unresolved_constructor_nominal(field_ty)
                    })
            }
            Type::ValueObject { base, .. } => self.type_contains_unresolved_constructor_nominal(base),
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner) => self.type_contains_unresolved_constructor_nominal(inner),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                self.type_contains_unresolved_constructor_nominal(key)
                    || self.type_contains_unresolved_constructor_nominal(value)
            }
            Type::Tuple(items) | Type::Union(items) => items
                .iter()
                .any(|item| self.type_contains_unresolved_constructor_nominal(item)),
            Type::TupleShape(shape) => {
                shape.prefix
                    .iter()
                    .chain(shape.suffix.iter())
                    .any(|item| self.type_contains_unresolved_constructor_nominal(item))
                    || match &shape.middle {
                        Some(TupleMiddle::Unbounded(inner)) => {
                            self.type_contains_unresolved_constructor_nominal(inner)
                        }
                        _ => false,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params
                    .iter()
                    .any(|param| self.type_contains_unresolved_constructor_nominal(param))
                    || self.type_contains_unresolved_constructor_nominal(ret)
            }
            _ => false,
        }
    }

    pub(super) fn rebind_inherited_constructor_self_type(
        &self,
        ty: &Type,
        base_name: &str,
        subclass_result_ty: &Type,
    ) -> Type {
        match ty {
            Type::Record { name, .. } if name == base_name => subclass_result_ty.clone(),
            Type::List(inner) => Type::List(Box::new(
                self.rebind_inherited_constructor_self_type(inner, base_name, subclass_result_ty)
            )),
            Type::Set(inner) => Type::Set(Box::new(
                self.rebind_inherited_constructor_self_type(inner, base_name, subclass_result_ty)
            )),
            Type::FrozenSet(inner) => Type::FrozenSet(Box::new(
                self.rebind_inherited_constructor_self_type(inner, base_name, subclass_result_ty)
            )),
            Type::Optional(inner) => Type::Optional(Box::new(
                self.rebind_inherited_constructor_self_type(inner, base_name, subclass_result_ty)
            )),
            Type::TupleVar(inner) => Type::TupleVar(Box::new(
                self.rebind_inherited_constructor_self_type(inner, base_name, subclass_result_ty)
            )),
            Type::TypeType(inner) => Type::TypeType(Box::new(
                self.rebind_inherited_constructor_self_type(inner, base_name, subclass_result_ty)
            )),
            Type::Dict(key, value) => Type::Dict(
                Box::new(self.rebind_inherited_constructor_self_type(key, base_name, subclass_result_ty)),
                Box::new(self.rebind_inherited_constructor_self_type(value, base_name, subclass_result_ty)),
            ),
            Type::Tuple(items) => Type::Tuple(items.iter()
                .map(|item| self.rebind_inherited_constructor_self_type(item, base_name, subclass_result_ty))
                .collect()),
            Type::Union(items) => Type::Union(items.iter()
                .map(|item| self.rebind_inherited_constructor_self_type(item, base_name, subclass_result_ty))
                .collect()),
            Type::Fun { params, effect, ret } => Type::Fun {
                params: params.iter()
                    .map(|param| self.rebind_inherited_constructor_self_type(param, base_name, subclass_result_ty))
                    .collect(),
                effect: effect.clone(),
                ret: Box::new(self.rebind_inherited_constructor_self_type(ret, base_name, subclass_result_ty)),
            },
            Type::Record { name, fields } => Type::Record {
                name: name.clone(),
                fields: fields.iter()
                    .map(|(field, field_ty)| {
                        (
                            field.clone(),
                            self.rebind_inherited_constructor_self_type(field_ty, base_name, subclass_result_ty),
                        )
                    })
                    .collect(),
            },
            Type::ValueObject { name, base } => Type::ValueObject {
                name: name.clone(),
                base: Box::new(self.rebind_inherited_constructor_self_type(base, base_name, subclass_result_ty)),
            },
            other => other.clone(),
        }
    }

    pub(super) fn infer_metaclass_call_result(
        &mut self,
        name: &str,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        explicit_type_args: Option<&[Type]>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Option<Type> {
        let metaclass_name = class_info.metaclass_name.as_ref()?;
        let meta_info = self.class_infos.get(metaclass_name)?.clone();
        if !meta_info.has_explicit_call {
            return None;
        }
        let informative_sig = !meta_info.explicit_call_params.is_empty()
            || meta_info.explicit_call_param_kinds.iter().any(|kind| !matches!(kind, ParamKind::Args | ParamKind::Kwargs));
        if informative_sig {
            let empty_map = HashMap::new();
            self.check_constructor_signature(
                &meta_info.explicit_call_param_names,
                &meta_info.explicit_call_params,
                &meta_info.explicit_call_param_kinds,
                &meta_info.explicit_call_param_has_default,
                meta_info.explicit_call_min_arity,
                meta_info.explicit_call_has_varargs,
                meta_info.explicit_call_has_varkwargs,
                &empty_map,
                positional_arg_types,
                named_kwarg_types,
                span,
            );
            if meta_info.explicit_call_returns_instance {
                // A metaclass __call__ that returns the instance type does not
                // replace __new__/__init__ validation for the constructed class.
                return None;
            }
        }
        let Some(ret_ty) = &meta_info.explicit_call_return else {
            return None;
        };
        if meta_info.explicit_call_returns_instance {
            return None;
        }
        Some(self.instantiate_metaclass_call_return(
            ret_ty,
            meta_info.explicit_call_cls_type.as_ref(),
            name,
            class_info,
            type_arg_map,
            explicit_type_args,
        ))
    }

    pub(super) fn constructor_type_arg_map(
        &mut self,
        class_info: &ClassInfo,
        explicit_type_args: Option<&[Type]>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> HashMap<TypeVarId, Type> {
        let mut map = HashMap::new();
        for tp in &class_info.type_params {
            if matches!(tp.kind, TypeVarKind::TypeVarTuple) {
                continue;
            }
            map.insert(tp.id, Type::Var(self.fresh.fresh_type_var()));
        }
        if let Some(type_args) = explicit_type_args {
            let variadic_count = class_info
                .type_params
                .iter()
                .filter(|tp| matches!(tp.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec))
                .count();
            if variadic_count == 0 && type_args.len() > class_info.type_params.len() && !class_info.type_params.is_empty() {
                self.errors.push(TypeError::other(
                    format!(
                        "too many type arguments for '{}' (expected {}, got {})",
                        class_info.name,
                        class_info.type_params.len(),
                        type_args.len(),
                    ),
                    span,
                ));
            }
            for (id, ty) in self.specialization_type_arg_map(class_info, type_args) {
                map.insert(id, ty);
            }
            for tp in &class_info.type_params {
                let needs_default = match map.get(&tp.id) {
                    Some(Type::Var(_)) | Some(Type::Unknown) | None => true,
                    _ => false,
                };
                if needs_default && let Some(default_ty) = tp.default.as_deref() {
                    let substituted_default = self.substitute_type_params(default_ty, &map);
                    map.insert(tp.id, substituted_default);
                }
            }
        } else {
            self.infer_variadic_constructor_type_args(
                class_info,
                positional_arg_types,
                named_kwarg_types,
                &mut map,
            );
        }
        map
    }

    pub(super) fn infer_explicit_new_ctor_call(
        &mut self,
        name: &str,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        explicit_type_args: Option<&[Type]>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Result<Type, TypeError> {
        if let (Some(Type::TypeType(expected_cls)), Some(type_args)) = (&class_info.explicit_new_cls_type, explicit_type_args) {
            let expected = self.substitute_type_params(expected_cls, type_arg_map);
            let got = self.specialized_constructor_result_type(name, class_info, type_arg_map, Some(type_args));
            if !Self::assert_type_equivalent(&expected, &got) {
                self.errors.push(TypeError::other(
                    format!("constructor '{}' cannot be specialized with these type arguments", name),
                    span,
                ));
            }
        }

        self.check_constructor_signature(
            &class_info.explicit_new_param_names,
            &class_info.explicit_new_params,
            &class_info.explicit_new_param_kinds,
            &class_info.explicit_new_param_has_default,
            class_info.explicit_new_min_arity,
            class_info.explicit_new_has_varargs,
            class_info.explicit_new_has_varkwargs,
            type_arg_map,
            positional_arg_types,
            named_kwarg_types,
            span,
        );

        if let Some(ret_ty) = &class_info.explicit_new_return {
            let resolved_ret = self.substitute_type_params(ret_ty, type_arg_map);
            if !class_info.explicit_new_returns_instance {
                return Ok(resolved_ret);
            }
            if self.record_type_has_type_args(&resolved_ret) {
                self.check_explicit_init_after_new(class_info, type_arg_map, positional_arg_types, named_kwarg_types, span, &resolved_ret);
                return Ok(resolved_ret);
            }
        }

        let result_ty = self.specialized_constructor_result_type(name, class_info, type_arg_map, explicit_type_args);
        self.check_explicit_init_after_new(class_info, type_arg_map, positional_arg_types, named_kwarg_types, span, &result_ty);
        Ok(result_ty)
    }

    pub(super) fn instantiate_metaclass_call_return(
        &self,
        ret_ty: &Type,
        cls_ty: Option<&Type>,
        class_name: &str,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        explicit_type_args: Option<&[Type]>,
    ) -> Type {
        if let (Some(Type::TypeType(inner)), Type::Var(ret_id)) = (cls_ty, ret_ty) {
            if let Type::Var(inner_id) = inner.as_ref() {
                if inner_id == ret_id {
                    return self.specialized_constructor_result_type(class_name, class_info, type_arg_map, explicit_type_args);
                }
            }
        }
        self.substitute_type_params(ret_ty, type_arg_map)
    }

    pub(super) fn check_explicit_init_after_new(
        &mut self,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
        result_ty: &Type,
    ) {
        if !class_info.has_explicit_init {
            return;
        }
        self.check_constructor_signature(
            &class_info.explicit_init_param_names,
            &class_info.explicit_init_params,
            &class_info.explicit_init_param_kinds,
            &class_info.explicit_init_param_has_default,
            class_info.explicit_init_min_arity,
            class_info.explicit_init_has_varargs,
            class_info.explicit_init_has_varkwargs,
            type_arg_map,
            positional_arg_types,
            named_kwarg_types,
            span,
        );
        let _ = result_ty;
    }

    pub(super) fn check_constructor_signature(
        &mut self,
        param_names: &[String],
        params: &[Type],
        param_kinds: &[ParamKind],
        param_has_default: &[bool],
        min_arity: usize,
        has_varargs: bool,
        has_varkwargs: bool,
        type_arg_map: &HashMap<TypeVarId, Type>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) {
        let substituted_params: Vec<Type> = params.iter()
            .map(|param| self.substitute_type_params(param, type_arg_map))
            .collect();
        let mut filled = vec![false; substituted_params.len()];
        let mut ordered_args: Vec<Option<Type>> = vec![None; substituted_params.len()];
        for (idx, arg_ty) in positional_arg_types.iter().enumerate() {
            let Some(param_ty) = substituted_params.get(idx) else {
                if has_varargs {
                    let variadic_ty = substituted_params.last().cloned().unwrap_or(Type::Unknown);
                    let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                    if let Err(err) = u.unify(arg_ty, &variadic_ty, span) {
                        self.errors.push(err);
                    }
                    continue;
                }
                self.errors.push(TypeError::arity(substituted_params.len(), positional_arg_types.len(), span));
                return;
            };
            filled[idx] = true;
            ordered_args[idx] = Some(arg_ty.clone());
            let arg_resolved = self.subst.resolve_type(arg_ty);
            let param_resolved = self.subst.resolve_type(param_ty);
            let arg_display = self.subst.display_type(&arg_resolved);
            let param_display = self.subst.display_type(&param_resolved);
            let same_nominal_name = matches!(
                (&arg_resolved, &param_resolved),
                (Type::Record { name: left, .. }, Type::Record { name: right, .. })
                | (Type::Record { name: left, .. }, Type::ValueObject { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::Record { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::ValueObject { name: right, .. })
                    if left == right
            ) || self.subst.display_type(&arg_resolved) == self.subst.display_type(&param_resolved);
            let nominal_variance_verdict = self.nominal_variance_verdict(arg_ty, param_ty);
            if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && (self.nominal_type_args_conflict(param_ty, arg_ty)
                    || matches!(nominal_variance_verdict, Some(false)))
            {
                self.errors.push(TypeError::mismatch(
                    param_display,
                    arg_display,
                    span,
                ));
            } else if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && same_nominal_name
            {
                continue;
            } else if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && !self.is_assignable_with_aliases(arg_ty, param_ty)
            {
                self.errors.push(TypeError::mismatch(
                    param_display,
                    arg_display,
                    span,
                ));
            } else if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
            {
                continue;
            } else {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if let Err(err) = u.unify(arg_ty, param_ty, span) {
                    self.errors.push(err);
                }
            }
        }
        for (kw_name, kw_ty) in named_kwarg_types {
            let Some(idx) = param_names.iter().position(|param_name| param_name == kw_name) else {
                if has_varkwargs {
                    continue;
                }
                self.errors.push(TypeError::other(
                    format!("unexpected keyword argument '{}'", kw_name),
                    span,
                ));
                return;
            };
            if matches!(param_kinds.get(idx), Some(ParamKind::PositionalOnly)) {
                self.errors.push(TypeError::other(
                    format!("unexpected keyword argument '{}'", kw_name),
                    span,
                ));
                return;
            }
            if filled[idx] {
                self.errors.push(TypeError::other(
                    format!("multiple values for argument '{}'", kw_name),
                    span,
                ));
                return;
            }
            filled[idx] = true;
            ordered_args[idx] = Some(kw_ty.clone());
            let param_ty = &substituted_params[idx];
            let kw_resolved = self.subst.resolve_type(kw_ty);
            let param_resolved = self.subst.resolve_type(param_ty);
            let nominal_variance_verdict = self.nominal_variance_verdict(kw_ty, param_ty);
            if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && (self.nominal_type_args_conflict(param_ty, kw_ty)
                    || matches!(nominal_variance_verdict, Some(false)))
            {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&param_resolved),
                    self.subst.display_type(&kw_resolved),
                    span,
                ));
            } else if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && !self.is_assignable_with_aliases(kw_ty, param_ty)
            {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&param_resolved),
                    self.subst.display_type(&kw_resolved),
                    span,
                ));
            } else if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
            {
                continue;
            } else {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if let Err(err) = u.unify(kw_ty, param_ty, span) {
                    self.errors.push(err);
                }
            }
        }
        if ordered_args.iter().all(|arg| arg.is_some()) {
            let ordered_args: Vec<Type> = ordered_args.into_iter().flatten().collect();
            let mut variadic_ids = HashSet::new();
            for param_ty in &substituted_params {
                Self::collect_constructor_variadic_ids(param_ty, &mut variadic_ids);
            }
            if !variadic_ids.is_empty() {
                let mut bindings = HashMap::new();
                for (param_ty, arg_ty) in substituted_params.iter().zip(ordered_args.iter()) {
                    if let Some((expected, got)) = self.collect_constructor_variadic_callable_conflict(
                        param_ty,
                        arg_ty,
                        &variadic_ids,
                        &mut bindings,
                    ) {
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(&expected),
                            self.subst.display_type(&got),
                            span,
                        ));
                        break;
                    }
                }
            }
            self.check_repeated_generic_param_consistency(&substituted_params, &ordered_args, span);
        }
        let provided = filled.iter().filter(|is_filled| **is_filled).count();
        if provided < min_arity && !self.suppress_constructor_arity {
            self.errors.push(TypeError::arity(min_arity, provided, span));
            return;
        }
        for (idx, has_default) in param_has_default.iter().enumerate() {
            if matches!(param_kinds.get(idx), Some(ParamKind::Args | ParamKind::Kwargs)) {
                continue;
            }
            if !filled.get(idx).copied().unwrap_or(false) && !has_default && !self.suppress_constructor_arity {
                self.errors.push(TypeError::arity(min_arity, provided, span));
                return;
            }
        }
    }

    pub(super) fn infer_dataclass_explicit_init_ctor_call(
        &mut self,
        name: &str,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Option<Result<Type, TypeError>> {
        if !class_info.is_dataclass || class_info.dataclass_simple_ctor {
            return None;
        }
        if !class_info.has_explicit_init {
            if !class_info.dataclass_init {
                self.errors.push(TypeError::other(
                    format!("dataclass '{}' has no synthesized __init__ and no explicit __init__", name),
                    span,
                ));
                return Some(Ok(self.constructor_result_type(name, class_info)));
            }
            return Some(self.infer_simple_dataclass_ctor_call(
                name,
                class_info,
                type_arg_map,
                positional_arg_types,
                named_kwarg_types,
                span,
            ));
        }
        let ctor_params = &class_info.explicit_init_params;
        let min_arity = class_info.explicit_init_min_arity;
        let max_arity = if class_info.explicit_init_has_varargs {
            None
        } else {
            Some(ctor_params.len())
        };
        let mut filled = vec![false; ctor_params.len()];
        for (idx, arg_ty) in positional_arg_types.iter().enumerate() {
            let Some(param_ty) = ctor_params.get(idx) else {
                if class_info.explicit_init_has_varargs {
                    let variadic_ty = ctor_params.last().cloned().unwrap_or(Type::Unknown);
                    let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                    if let Err(err) = u.unify(arg_ty, &variadic_ty, span) {
                        self.errors.push(err);
                    }
                    continue;
                }
                self.errors.push(TypeError::arity(ctor_params.len(), positional_arg_types.len(), span));
                return Some(Ok(self.constructor_result_type(name, class_info)));
            };
            filled[idx] = true;
            let arg_resolved = self.subst.resolve_type(arg_ty);
            let param_resolved = self.subst.resolve_type(param_ty);
            let same_nominal_name = matches!(
                (&arg_resolved, &param_resolved),
                (Type::Record { name: left, .. }, Type::Record { name: right, .. })
                | (Type::Record { name: left, .. }, Type::ValueObject { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::Record { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::ValueObject { name: right, .. })
                    if left == right
            ) || self.subst.display_type(&arg_resolved) == self.subst.display_type(&param_resolved);
            if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && same_nominal_name
            {
                continue;
            } else if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && !assignable::is_assignable(arg_ty, param_ty, &self.subst, &self.hierarchy)
            {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&param_resolved),
                    self.subst.display_type(&arg_resolved),
                    span,
                ));
            } else if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
            {
                continue;
            } else {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if let Err(err) = u.unify(arg_ty, param_ty, span) {
                    self.errors.push(err);
                }
            }
        }
        for (kw_name, kw_ty) in named_kwarg_types {
            let Some(idx) = class_info.explicit_init_param_names.iter().position(|param_name| param_name == kw_name) else {
                if class_info.explicit_init_has_varkwargs {
                    continue;
                }
                self.errors.push(TypeError::other(
                    format!("unexpected keyword argument '{}'", kw_name),
                    span,
                ));
                return Some(Ok(self.constructor_result_type(name, class_info)));
            };
            if matches!(class_info.explicit_init_param_kinds.get(idx), Some(ParamKind::PositionalOnly)) {
                self.errors.push(TypeError::other(
                    format!("unexpected keyword argument '{}'", kw_name),
                    span,
                ));
                return Some(Ok(self.constructor_result_type(name, class_info)));
            }
            if filled[idx] {
                self.errors.push(TypeError::other(
                    format!("multiple values for argument '{}'", kw_name),
                    span,
                ));
                return Some(Ok(self.constructor_result_type(name, class_info)));
            }
            filled[idx] = true;
            let param_ty = &ctor_params[idx];
            let kw_resolved = self.subst.resolve_type(kw_ty);
            let param_resolved = self.subst.resolve_type(param_ty);
            let same_nominal_name = matches!(
                (&kw_resolved, &param_resolved),
                (Type::Record { name: left, .. }, Type::Record { name: right, .. })
                | (Type::Record { name: left, .. }, Type::ValueObject { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::Record { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::ValueObject { name: right, .. })
                    if left == right
            ) || self.subst.display_type(&kw_resolved) == self.subst.display_type(&param_resolved);
            if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && same_nominal_name
            {
                continue;
            } else if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
                && !assignable::is_assignable(kw_ty, param_ty, &self.subst, &self.hierarchy)
            {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&param_resolved),
                    self.subst.display_type(&kw_resolved),
                    span,
                ));
            } else if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                && !matches!(param_resolved, Type::Unknown | Type::Var(_))
            {
                continue;
            } else {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if let Err(err) = u.unify(kw_ty, param_ty, span) {
                    self.errors.push(err);
                }
            }
        }
        let provided = filled.iter().filter(|is_filled| **is_filled).count();
        if provided < min_arity {
            self.errors.push(TypeError::arity(min_arity, provided, span));
            return Some(Ok(self.constructor_result_type(name, class_info)));
        }
        if let Some(max_arity) = max_arity {
            if positional_arg_types.len() > max_arity {
                self.errors.push(TypeError::arity(max_arity, positional_arg_types.len(), span));
                return Some(Ok(self.constructor_result_type(name, class_info)));
            }
        }
        for (idx, has_default) in class_info.explicit_init_param_has_default.iter().enumerate() {
            if !filled.get(idx).copied().unwrap_or(false) && !has_default {
                self.errors.push(TypeError::arity(min_arity, provided, span));
                return Some(Ok(self.constructor_result_type(name, class_info)));
            }
        }
        Some(Ok(self.constructor_result_type(name, class_info)))
    }

    pub(super) fn infer_simple_dataclass_ctor_call(
        &mut self,
        name: &str,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Result<Type, TypeError> {
        let result_ty =
            self.specialized_constructor_result_type(name, class_info, type_arg_map, None);
        let ctor_fields = self.collect_dataclass_ctor_fields(class_info, type_arg_map, &result_ty);
        let positional_field_count = ctor_fields.iter().filter(|(_, _, _, is_kw_only, _)| !*is_kw_only).count();

        if positional_arg_types.len() > positional_field_count {
            self.errors.push(TypeError::arity(positional_field_count, positional_arg_types.len(), span));
        }

        let mut filled = vec![false; ctor_fields.len()];
        for (idx, arg_ty) in positional_arg_types.iter().enumerate() {
            let Some(field_idx) = ctor_fields.iter().enumerate()
                .filter(|(_, (_, _, _, is_kw_only, _))| !*is_kw_only)
                .map(|(field_idx, _)| field_idx)
                .nth(idx)
            else { break; };
            let field_ty = &ctor_fields[field_idx].1;
            filled[field_idx] = true;
            let arg_resolved = self.subst.resolve_type(arg_ty);
            let field_resolved = self.subst.resolve_type(field_ty);
            let same_nominal_name = matches!(
                (&arg_resolved, &field_resolved),
                (Type::Record { name: left, .. }, Type::Record { name: right, .. })
                | (Type::Record { name: left, .. }, Type::ValueObject { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::Record { name: right, .. })
                | (Type::ValueObject { name: left, .. }, Type::ValueObject { name: right, .. })
                    if left == right
            ) || self.subst.display_type(&arg_resolved) == self.subst.display_type(&field_resolved);
            if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                && same_nominal_name
            {
                continue;
            } else if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                && !assignable::is_assignable(arg_ty, field_ty, &self.subst, &self.hierarchy)
            {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&field_resolved),
                    self.subst.display_type(&arg_resolved),
                    span,
                ));
            } else if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                && !matches!(field_resolved, Type::Unknown | Type::Var(_))
            {
                continue;
            } else {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if let Err(err) = u.unify(arg_ty, field_ty, span) {
                    self.errors.push(err);
                }
            }
        }

        for (kw_name, kw_ty) in named_kwarg_types {
            if let Some(idx) = ctor_fields.iter().position(|(field_name, _, _, _, alias)| {
                field_name == kw_name || alias.as_ref().is_some_and(|alias| alias == kw_name)
            }) {
                if filled[idx] {
                    self.errors.push(TypeError::other(
                        format!("multiple values for argument '{}'", kw_name),
                        span,
                    ));
                    continue;
                }
                filled[idx] = true;
                let (_, field_ty, _, _, _) = &ctor_fields[idx];
                let kw_resolved = self.subst.resolve_type(kw_ty);
                let field_resolved = self.subst.resolve_type(field_ty);
                let same_nominal_name = matches!(
                    (&kw_resolved, &field_resolved),
                    (Type::Record { name: left, .. }, Type::Record { name: right, .. })
                    | (Type::Record { name: left, .. }, Type::ValueObject { name: right, .. })
                    | (Type::ValueObject { name: left, .. }, Type::Record { name: right, .. })
                    | (Type::ValueObject { name: left, .. }, Type::ValueObject { name: right, .. })
                        if left == right
                ) || self.subst.display_type(&kw_resolved) == self.subst.display_type(&field_resolved);
                if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                    && same_nominal_name
                {
                    continue;
                } else if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(kw_ty, field_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&field_resolved),
                        self.subst.display_type(&kw_resolved),
                        span,
                    ));
                } else if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                {
                    continue;
                } else {
                    let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                    if let Err(err) = u.unify(kw_ty, field_ty, span) {
                        self.errors.push(err);
                    }
                }
            } else {
                self.errors.push(TypeError::other(
                    format!("unexpected keyword argument '{}'", kw_name),
                    span,
                ));
            }
        }

        let required = ctor_fields.iter().filter(|(_, _, is_required, _, _)| *is_required).count();
        let provided = filled.iter().filter(|filled| **filled).count();
        if ctor_fields.iter().enumerate().any(|(idx, (_, _, is_required, _, _))| *is_required && !filled[idx]) {
            self.errors.push(TypeError::arity(required, provided, span));
        }

        Ok(result_ty)
    }

    fn collect_dataclass_ctor_fields(
        &self,
        class_info: &ClassInfo,
        type_arg_map: &HashMap<TypeVarId, Type>,
        result_ty: &Type,
    ) -> Vec<(String, Type, bool, bool, Option<String>)> {
        fn collect_into(
            this: &Checker,
            class_info: &ClassInfo,
            type_arg_map: &HashMap<TypeVarId, Type>,
            result_ty: &Type,
            seen: &mut HashSet<String>,
            out: &mut Vec<(String, Type, bool, bool, Option<String>)>,
        ) {
            if !seen.insert(class_info.name.clone()) {
                return;
            }

            for base_ty in &class_info.base_types {
                let substituted_base = this.substitute_type_params(base_ty, type_arg_map);
                let Type::Record { name: base_name, fields } = this.subst.resolve_type(&substituted_base) else {
                    continue;
                };
                let Some(base_info) = this.class_infos.get(&base_name) else {
                    continue;
                };
                if !base_info.is_dataclass {
                    continue;
                }
                let mut base_type_arg_map = HashMap::new();
                if let Some(type_args) = this.type_args_from_record_fields(&fields) {
                    for (tp, arg_ty) in base_info.type_params.iter().zip(type_args.iter()) {
                        base_type_arg_map.insert(tp.id, arg_ty.clone());
                    }
                }
                collect_into(this, base_info, &base_type_arg_map, result_ty, seen, out);
            }

            for field_name in &class_info.field_order {
                let Some(field) = class_info.fields.get(field_name) else {
                    continue;
                };
                if !field.include_in_init {
                    continue;
                }
                let field_ty = field.assignment_ty.clone().unwrap_or_else(|| field.ty.clone());
                let field_ty = this.substitute_type_params(&field_ty, type_arg_map);
                let field_ty = this.rebind_member_self_type(field, &field_ty, result_ty);
                let entry = (
                    field_name.clone(),
                    field_ty,
                    !field.has_default,
                    field.is_kw_only,
                    field.init_alias.clone(),
                );
                if let Some(idx) = out.iter().position(|(existing, ..)| existing == field_name) {
                    out[idx] = entry;
                } else {
                    out.push(entry);
                }
            }
        }

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        collect_into(self, class_info, type_arg_map, result_ty, &mut seen, &mut out);
        out
    }

    pub(super) fn infer_typedef_constructor_fallback(
        &mut self,
        name: &str,
        explicit_type_args: Option<&[Type]>,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        span: Span,
    ) -> Option<Type> {
        if let Some(class_info) = self.class_infos.get(name).filter(|info| info.is_namedtuple).cloned() {
            let type_arg_map = self.constructor_type_arg_map(
                &class_info,
                explicit_type_args,
                positional_arg_types,
                named_kwarg_types,
                span,
            );
            let namedtuple_fields: Vec<(String, Type, bool)> = class_info.field_order.iter()
                .filter_map(|field_name| {
                    class_info.fields.get(field_name)
                        .map(|field| (
                            field_name.clone(),
                            self.substitute_type_params(&field.ty, &type_arg_map),
                            field.has_default,
                        ))
                })
                .collect();
            let required = namedtuple_fields.iter().filter(|(_, _, has_default)| !has_default).count();
            if positional_arg_types.len() > namedtuple_fields.len() {
                self.errors.push(TypeError::arity(namedtuple_fields.len(), positional_arg_types.len(), span));
                return Some(Type::Record {
                    name: name.to_string(),
                    fields: namedtuple_fields.iter()
                        .map(|(field_name, field_ty, _)| (field_name.clone(), field_ty.clone()))
                        .collect(),
                });
            }
            let mut filled = vec![false; namedtuple_fields.len()];
            for (i, arg_ty) in positional_arg_types.iter().enumerate() {
                let field_ty = &namedtuple_fields[i].1;
                filled[i] = true;
                let arg_resolved = self.subst.resolve_type(arg_ty);
                let field_resolved = self.subst.resolve_type(field_ty);
                if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(arg_ty, field_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&field_resolved),
                        self.subst.display_type(&arg_resolved),
                        span,
                    ));
                }
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if let Err(err) = u.unify(arg_ty, field_ty, span) {
                    self.errors.push(err);
                }
            }
            for (kw_name, kw_ty) in named_kwarg_types {
                let Some(idx) = namedtuple_fields.iter().position(|(field_name, _, _)| field_name == kw_name) else {
                    self.errors.push(TypeError::other(
                        format!("unexpected keyword argument '{}'", kw_name),
                        span,
                    ));
                    continue;
                };
                if filled[idx] {
                    self.errors.push(TypeError::other(
                        format!("multiple values for argument '{}'", kw_name),
                        span,
                    ));
                    continue;
                }
                filled[idx] = true;
                let field_ty = &namedtuple_fields[idx].1;
                let kw_resolved = self.subst.resolve_type(kw_ty);
                let field_resolved = self.subst.resolve_type(field_ty);
                if !matches!(kw_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(kw_ty, field_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&field_resolved),
                        self.subst.display_type(&kw_resolved),
                        span,
                    ));
                }
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if let Err(err) = u.unify(kw_ty, field_ty, span) {
                    self.errors.push(err);
                }
            }
            let provided = filled.iter().filter(|filled| **filled).count();
            if namedtuple_fields.iter().enumerate().any(|(idx, (_, _, has_default))| !has_default && !filled[idx]) {
                self.errors.push(TypeError::arity(required, provided, span));
            }
            return Some(Type::Record {
                name: name.to_string(),
                fields: namedtuple_fields.iter()
                    .map(|(field_name, field_ty, _)| (field_name.clone(), field_ty.clone()))
                    .collect(),
            });
        }
        let typedef = self.type_defs.get(name).cloned()?;
        if let Some(class_info) = self.class_infos.get(name).cloned() {
            if self.class_uses_object_ctor(&class_info) {
                let total_args = positional_arg_types.len() + named_kwarg_types.len();
                if total_args > 0 {
                    self.errors.push(TypeError::arity(0, total_args, span));
                }
                let type_arg_map = self.constructor_type_arg_map(
                    &class_info,
                    explicit_type_args,
                    positional_arg_types,
                    named_kwarg_types,
                    span,
                );
                return Some(self.specialized_constructor_result_type(
                    name,
                    &class_info,
                    &type_arg_map,
                    explicit_type_args,
                ));
            }
        }

        let required = typedef.fields.iter().filter(|f| !f.has_default).count();
        let total_args = positional_arg_types.len() + named_kwarg_types.len();
        if total_args > typedef.fields.len() && !typedef.fields.is_empty() {
            if !self.class_symbol_has_nontrivial_bases(name) {
                self.errors.push(TypeError::arity(typedef.fields.len(), total_args, span));
            }
            return None;
        }
        if total_args < required || positional_arg_types.len() > typedef.fields.len() {
            return None;
        }

        for (i, arg_ty) in positional_arg_types.iter().enumerate() {
            let field_ty = &typedef.fields[i].ty;
            if typedef.base_type.is_some() {
                let arg_resolved = self.subst.resolve_type(arg_ty);
                let field_resolved = self.subst.resolve_type(field_ty);
                if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                    && !matches!(field_resolved, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(arg_ty, field_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&field_resolved),
                        self.subst.display_type(&arg_resolved),
                        span,
                    ));
                }
            }
            let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
            let _ = u.unify(arg_ty, field_ty, span);
        }

        if let Some(class_info) = self.class_infos.get(name).cloned() {
            let type_arg_map = self.constructor_type_arg_map(
                &class_info,
                explicit_type_args,
                positional_arg_types,
                named_kwarg_types,
                span,
            );
            return Some(self.specialized_constructor_result_type(
                name,
                &class_info,
                &type_arg_map,
                explicit_type_args,
            ));
        }
        if let Some(base) = &typedef.base_type {
            return Some(Type::ValueObject {
                name: name.to_string(),
                base: Box::new(base.clone()),
            });
        }
        Some(Type::Record {
            name: name.to_string(),
            fields: typedef.fields.iter()
                .map(|f| (f.name.clone(), f.ty.clone()))
                .collect(),
        })
    }

    pub(super) fn specialization_type_arg_map(
        &self,
        class_info: &ClassInfo,
        type_args: &[Type],
    ) -> HashMap<TypeVarId, Type> {
        let mut map = HashMap::new();
        let mut idx = 0usize;
        for (tp_index, tp) in class_info.type_params.iter().enumerate() {
            match tp.kind {
                TypeVarKind::ParamSpec => {
                    let mapped = if idx >= type_args.len() {
                        Type::Unknown
                    } else if type_args.len() - idx == 1 {
                        match &type_args[idx] {
                            Type::Tuple(items) => Type::Tuple(items.clone()),
                            other => other.clone(),
                        }
                    } else {
                        Type::Tuple(type_args[idx..].to_vec())
                    };
                    map.insert(tp.id, mapped);
                    idx = type_args.len();
                }
                TypeVarKind::TypeVarTuple => {
                    let trailing_non_variadic = class_info.type_params[tp_index + 1..]
                        .iter()
                        .filter(|tp| !matches!(tp.kind, TypeVarKind::TypeVarTuple))
                        .count();
                    let end = type_args.len().saturating_sub(trailing_non_variadic);
                    let mapped = if idx > end {
                        Type::Tuple(Vec::new())
                    } else if end.saturating_sub(idx) == 1 {
                        match &type_args[idx] {
                            Type::Tuple(_) | Type::TupleVar(_) | Type::TupleShape(_) => type_args[idx].clone(),
                            other => Type::Tuple(vec![other.clone()]),
                        }
                    } else {
                        Type::Tuple(type_args[idx..end].to_vec())
                    };
                    map.insert(tp.id, mapped);
                    idx = end;
                }
                _ => {
                    let mapped = type_args.get(idx).cloned().unwrap_or(Type::Unknown);
                    map.insert(tp.id, mapped);
                    idx += 1;
                }
            }
        }
        map
    }

    pub(super) fn infer_variadic_constructor_type_args(
        &self,
        class_info: &ClassInfo,
        positional_arg_types: &[Type],
        named_kwarg_types: &[(String, Type)],
        map: &mut HashMap<TypeVarId, Type>,
    ) {
        let variadic_ids: Vec<TypeVarId> = class_info
            .type_params
            .iter()
            .filter(|tp| matches!(tp.kind, TypeVarKind::TypeVarTuple))
            .map(|tp| tp.id)
            .collect();
        if variadic_ids.len() != 1 || !named_kwarg_types.is_empty() {
            return;
        }
        let variadic_id = variadic_ids[0];
        if map.contains_key(&variadic_id) {
            return;
        }
        for (param_ty, actual_ty) in class_info.explicit_init_params.iter().zip(positional_arg_types.iter()) {
            if let Some(inferred) = Self::infer_typevartuple_binding_from_types(param_ty, actual_ty, variadic_id) {
                map.insert(variadic_id, inferred);
                return;
            }
        }
    }

    pub(super) fn infer_typevartuple_binding_from_types(
        expected: &Type,
        actual: &Type,
        variadic_id: TypeVarId,
    ) -> Option<Type> {
        let Type::TupleShape(shape) = expected else {
            return None;
        };
        let Some(TupleMiddle::TypeVarTuple(id)) = shape.middle.as_ref() else {
            return None;
        };
        if *id != variadic_id {
            return None;
        }
        match actual {
            Type::Tuple(items) => {
                if items.len() < shape.prefix.len() + shape.suffix.len() {
                    return None;
                }
                if !items
                    .iter()
                    .take(shape.prefix.len())
                    .zip(shape.prefix.iter())
                    .all(|(actual, expected)| Self::assert_type_equivalent(actual, expected))
                {
                    return None;
                }
                if !items[items.len() - shape.suffix.len()..]
                    .iter()
                    .zip(shape.suffix.iter())
                    .all(|(actual, expected)| Self::assert_type_equivalent(actual, expected))
                {
                    return None;
                }
                let middle_start = shape.prefix.len();
                let middle_end = items.len() - shape.suffix.len();
                Some(Type::Tuple(items[middle_start..middle_end].to_vec()))
            }
            Type::TupleVar(inner) if shape.prefix.is_empty() && shape.suffix.is_empty() => {
                Some(Type::TupleVar(inner.clone()))
            }
            Type::TupleShape(actual_shape) if shape.prefix.is_empty() && shape.suffix.is_empty() => {
                Some(Type::TupleShape(actual_shape.clone()))
            }
            _ => None,
        }
    }
}
