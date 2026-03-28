use super::*;

impl Checker {
    fn cast_target_type(&mut self, expr: &Expr) -> Option<Type> {
        if let Some(target_ty) = self.expr_as_type(expr) {
            return Some(target_ty);
        }
        let inferred = self.infer_expr(expr).ok()?;
        match self.subst.resolve_type(&inferred) {
            Type::TypeType(inner) => Some(*inner),
            Type::Record { .. } | Type::Unknown | Type::Any => Some(inferred),
            _ => None,
        }
    }

    fn assert_type_is_enum_runtime_lookup_expr(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Index { obj, index } => {
                matches!(&obj.kind, ExprKind::Ident(name)
                    if self.class_infos.get(name).is_some_and(|info| info.is_enum))
                    && matches!(&index.kind, ExprKind::Str(_))
            }
            ExprKind::Call { func, args, kwargs } => {
                kwargs.is_empty()
                    && args.len() == 1
                    && matches!(&func.kind, ExprKind::Ident(name)
                        if self.class_infos.get(name).is_some_and(|info| info.is_enum))
            }
            ExprKind::Member { obj, field } if matches!(field.as_str(), "value" | "_value_" | "name" | "_name_") => {
                matches!(&obj.kind,
                    ExprKind::Member { obj: inner_obj, field: member_name }
                        if !member_name.is_empty()
                            && matches!(&inner_obj.kind, ExprKind::Ident(name)
                                if self.class_infos.get(name).is_some_and(|info| info.is_enum)))
            }
            _ => false,
        }
    }

    fn callable_signature_from_call_expr(&mut self, expr: &Expr) -> Option<CallableSignature> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let binding = self.env.lookup(name)?;
                if binding
                    .callable_params
                    .as_ref()
                    .is_some_and(|params| params.iter().any(|param| param.paramspec_component.is_some()))
                {
                    None
                } else {
                    self.callable_signature_from_binding(binding)
                }
            }
            ExprKind::Member { obj, field } => {
                let obj_ty = self.infer_expr(obj).ok()?;
                let resolve_member_sig = |this: &mut Checker,
                                          class_name: &str,
                                          fields: &[(String, Type)],
                                          drop_first: bool|
                 -> Option<CallableSignature> {
                    let class_info = this.class_infos.get(class_name)?.clone();
                    let member = class_info.methods.get(field)?.clone();
                    let qualified = format!("{class_name}.{field}");
                    let meta = this.method_meta.get(&qualified)?;
                    let type_arg_map = this
                        .type_args_from_record_fields(fields)
                        .filter(|type_args| !type_args.is_empty())
                        .map(|type_args| this.specialization_type_arg_map(&class_info, &type_args));
                    let member_ty = if let Some(type_arg_map) = type_arg_map.as_ref() {
                        this.substitute_type_params(&member.ty, type_arg_map)
                    } else {
                        member.ty.clone()
                    };
                    this.callable_signature_from_fun(&member_ty, meta, drop_first)
                };
                match self.subst.resolve_type(&obj_ty) {
                    Type::Record { name, fields } => {
                        let class_info = self.class_infos.get(&name)?.clone();
                        let member = class_info.methods.get(field)?.clone();
                        resolve_member_sig(self, &name, &fields, !member.is_static)
                    }
                    Type::TypeType(inner) => match self.subst.resolve_type(inner.as_ref()) {
                        Type::Record { name, fields } => {
                            let class_info = self.class_infos.get(&name)?.clone();
                            let member = class_info.methods.get(field)?.clone();
                            resolve_member_sig(self, &name, &fields, member.is_classmethod)
                        }
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(super) fn infer_call(
        &mut self,
        func: &Expr,
        args: &[Expr],
        kwargs: &[(String, Expr)],
        span: Span,
    ) -> Result<Type, TypeError> {
        let allowed_generics = self.current_annotation_allowed_generic_names();
        let forbidden_generics = self.current_forbidden_generic_names();
        self.validate_typevar_scope_in_expr_type_context(func, &allowed_generics, &forbidden_generics);
        if let ExprKind::Ident(name) = &func.kind && name == "assert_type" {
            if args.len() != 2 {
                return Err(TypeError {
                    kind: TypeErrorKind::ArityMismatch { expected: 2, got: args.len() },
                    span,
                });
            }
            let saved_suppress = self.suppress_constructor_arity;
            self.suppress_constructor_arity = true;
            let val_ty = self.infer_expr(&args[0])?;
            self.suppress_constructor_arity = saved_suppress;
            let expected = self.expr_as_type_reporting(&args[1]);
            let force_enum_runtime_mismatch = self.assert_type_is_enum_runtime_lookup_expr(&args[0])
                || matches!(
                    &args[0].kind,
                    ExprKind::Member { obj, field }
                        if matches!(field.as_str(), "value" | "_value_" | "name" | "_name_")
                            && self
                                .infer_expr(obj)
                                .ok()
                                .is_some_and(|obj_ty| self.type_is_enum_like(&obj_ty))
                );
            if let Some(exp_ty) = expected {
                let rv = self.subst.resolve_type(&val_ty);
                let re = self.subst.resolve_type(&exp_ty);
                let re_concrete = Self::assert_type_expected_supported(&re);
                if re_concrete
                    && (force_enum_runtime_mismatch
                        || matches!(
                            (&args[0].kind, &re),
                            (ExprKind::Member { field, .. }, Type::Int) if field == "value"
                        )
                        || (self.assert_type_value_expr_supported(&args[0], &val_ty)
                            && !Self::assert_type_equivalent(&rv, &re)))
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&re),
                        self.subst.display_type(&rv),
                        span,
                    ));
                }
            }
            return Ok(val_ty);
        }

        if self.expr_is_annotated_type_value(func) {
            return Err(TypeError::other("Annotated is not callable", func.span));
        }

        if let ExprKind::Ident(name) = &func.kind
            && !self.is_class_symbol_name(name)
            && let Some(binding) = self.env.lookup(name)
            && let Type::Record { name: class_name, .. } = self.subst.resolve_type(&binding.ty)
            && let Some(class_info) = self.class_infos.get(&class_name)
            && class_info.methods.get("__call__").is_some_and(|member| member.is_deprecated)
        {
            self.errors.push(TypeError::other(
                format!("use of deprecated method '{}.__call__'", class_name),
                span,
            ));
        }

        let call_target = self.classify_call_target(func)?;
        match call_target {
            CallTarget::ClassConstructor { class_name, explicit_type_args } => {
                self.report_deprecated_class_usage(func, span);
                self.infer_class_symbol_call_with_types(
                    &class_name,
                    explicit_type_args.as_deref(),
                    args,
                    kwargs,
                    span,
                    true,
                )
            }
            CallTarget::ClassObject { class_name, explicit_type_args } => {
                self.report_deprecated_class_usage(func, span);
                self.infer_class_symbol_call_with_types(
                    &class_name,
                    explicit_type_args.as_deref(),
                    args,
                    kwargs,
                    span,
                    false,
                )
            }
            CallTarget::TypeVarClassObject { bound } => {
                let positional_arg_types: Vec<Type> = args
                    .iter()
                    .map(|arg| self.infer_expr(arg))
                    .collect::<Result<_, _>>()?;
                let named_kwarg_types: Vec<(String, Type)> = kwargs
                    .iter()
                    .map(|(name, value)| Ok((name.clone(), self.infer_expr(value)?)))
                    .collect::<Result<_, TypeError>>()?;
                self.infer_typevar_class_object_call(
                    bound.as_ref(),
                    &positional_arg_types,
                    &named_kwarg_types,
                    span,
                )
            }
            CallTarget::Callable { qualified_name, func_ty, func_resolved } => {
                self.infer_callable_target_call(
                    func,
                    args,
                    kwargs,
                    span,
                    qualified_name,
                    func_ty,
                    func_resolved,
                )
            }
        }
    }

    pub(super) fn infer_callable_target_call(
        &mut self,
        func: &Expr,
        args: &[Expr],
        kwargs: &[(String, Expr)],
        span: Span,
        qualified_name: Option<String>,
        func_ty: Type,
        func_resolved: Type,
    ) -> Result<Type, TypeError> {
        if let ExprKind::Ident(name) = &func.kind
            && name == "type"
            && kwargs.is_empty()
            && args.len() == 1
        {
            let arg_ty = self.infer_expr(&args[0])?;
            let inner = self.subst.resolve_type(&arg_ty);
            return Ok(Type::TypeType(Box::new(inner)));
        }
        if matches!(func_resolved, Type::None) {
            return Err(TypeError::other("None is not callable", span));
        }
        if let ExprKind::Ident(name) = &func.kind && name == "cast" {
            if args.len() != 2 {
                return Err(TypeError {
                    kind: TypeErrorKind::ArityMismatch { expected: 2, got: args.len() },
                    span,
                });
            }
            let _ = self.infer_expr(&args[1])?;
            if let Some(target_ty) = self.cast_target_type(&args[0]) {
                return Ok(target_ty);
            }
            self.errors.push(TypeError::other(
                "invalid type expression for cast",
                args[0].span,
            ));
            return Ok(Type::Unknown);
        }
        let (arg_types, positional_arg_types, named_kwarg_types) =
            self.prepare_nonconstructor_call_args(&func_resolved, args, kwargs)?;
        if let ExprKind::Member { obj, field } = &func.kind
            && let ExprKind::Ident(class_name) = &obj.kind
            && self.is_class_symbol_name(class_name)
            && let Some(member) = self.lookup_class_method_member(class_name, field)
            && !member.is_static
            && !member.is_classmethod
            && let Some((first_arg_ty, first_arg_expr)) = positional_arg_types.first().zip(args.first())
        {
            let first_arg_resolved = self.subst.resolve_type(first_arg_ty);
            let exact_receiver = matches!(
                first_arg_resolved,
                Type::Record { ref name, .. } if name == class_name
            );
            if !matches!(first_arg_resolved, Type::Unknown | Type::Var(_)) && !exact_receiver {
                self.errors.push(TypeError::mismatch(
                    class_name.clone(),
                    self.subst.display_type(&first_arg_resolved),
                    first_arg_expr.span,
                ));
            }
        }
        if let Type::Fun { params, .. } = &func_resolved {
            for ((arg_expr, arg_ty), param_ty) in args.iter().zip(arg_types.iter()).zip(params.iter()) {
                let protocol_function_mismatch =
                    self.function_ident_protocol_mismatch(arg_expr, param_ty);
                let protocol_record_mismatch =
                    self.protocol_record_callable_mismatch(arg_ty, param_ty);
                let typevar_bound_mismatch =
                    self.typevar_bound_mismatch(param_ty, arg_ty);
                let concrete_protocol_metatype_mismatch =
                    self.concrete_protocol_metatype_mismatch(param_ty, arg_ty);
                if protocol_function_mismatch || protocol_record_mismatch {
                    let expected = self.subst.resolve_type(param_ty);
                    let got = self.subst.resolve_type(arg_ty);
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&expected),
                        self.subst.display_type(&got),
                        arg_expr.span,
                    ));
                } else if typevar_bound_mismatch {
                    let expected = self.subst.resolve_type(param_ty);
                    let got = self.subst.resolve_type(arg_ty);
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&expected),
                        self.subst.display_type(&got),
                        arg_expr.span,
                    ));
                } else if concrete_protocol_metatype_mismatch {
                    let expected = self.subst.resolve_type(param_ty);
                    let got = self.subst.resolve_type(arg_ty);
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&expected),
                        self.subst.display_type(&got),
                        arg_expr.span,
                    ));
                }
                let resolved_param = self.subst.resolve_type(param_ty);
                if matches!(resolved_param, Type::TypeType(_)) && self.expr_is_annotated_type_value(arg_expr) {
                    let actual = self.runtime_annotated_value_type(arg_expr);
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&resolved_param),
                        self.subst.display_type(&actual),
                        arg_expr.span,
                    ));
                }
            }
        }
        if let ExprKind::Ident(name) = &func.kind
            && let Some(td_name) = self.kwargs_unpack_typedicts.get(name).cloned()
        {
            self.check_kwargs_unpack_typedict_call(
                name,
                &td_name,
                positional_arg_types.len(),
                &named_kwarg_types,
                span,
            );
        }
        let mut arg_is_starred: Vec<bool> = args.iter().map(|arg| matches!(arg.kind, ExprKind::Starred(_))).collect();
        arg_is_starred.extend(std::iter::repeat(false).take(named_kwarg_types.len()));

        if let ExprKind::Member { obj, field } = &func.kind {
            let obj_ty = self.infer_expr(obj)?;
            if let Type::Record { name, .. } = self.subst.resolve_type(&obj_ty)
                && self.class_infos.get(&name).is_some_and(|info| info.is_typeddict)
            {
                if field == "get" {
                    return self.infer_typeddict_get_call(&name, args, span);
                }
                if field == "clear" {
                    if self.typeddict_mutable_dict_value_type(&name).is_none() {
                        self.errors.push(TypeError::other("clear not allowed on TypedDict", span));
                    }
                    return Ok(Type::None);
                }
                if field == "update" {
                    if let Some(first_arg_ty) = arg_types.first()
                        && let Type::Record { name: src_name, .. } = self.subst.resolve_type(first_arg_ty)
                        && self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict)
                        && self.typeddict_update_overwrites_readonly(&name, &src_name)
                    {
                        self.errors.push(TypeError::other(
                            "update not allowed when source TypedDict may overwrite read-only items",
                            span,
                        ));
                    }
                    return Ok(Type::None);
                }
            }
        }

        if let Some(ref qname) = qualified_name
            && qname == "np.load"
            && let Some(first_arg) = args.first()
            && let ExprKind::Str(path) = &first_arg.kind
            && let Some(tensor_ty) = self.try_infer_load_shape(path)
        {
            return Ok(tensor_ty);
        }

        if let ExprKind::Ident(name) = &func.kind {
            match name.as_str() {
                "iter" => {
                    return if arg_types.len() == 1 {
                        Ok(self.infer_iter_builtin_result(&arg_types[0]))
                    } else {
                        Ok(Type::Unknown)
                    };
                }
                "next" => {
                    return if arg_types.len() == 1 {
                        Ok(self.iterable_element_type(&arg_types[0]).unwrap_or(Type::Unknown))
                    } else {
                        Ok(Type::Unknown)
                    };
                }
                "enumerate" => {
                    return if !arg_types.is_empty() {
                        let item_ty = self.iterable_element_type(&arg_types[0]).unwrap_or(Type::Unknown);
                        Ok(Type::List(Box::new(Type::Tuple(vec![Type::Int, item_ty]))))
                    } else {
                        Ok(Type::Unknown)
                    };
                }
                "reversed" => {
                    return if arg_types.len() == 1 {
                        Ok(self.infer_reversed_builtin_result(&arg_types[0]))
                    } else {
                        Ok(Type::Unknown)
                    };
                }
                "sorted" => {
                    return if !arg_types.is_empty() {
                        Ok(Type::List(Box::new(
                            self.iterable_element_type(&arg_types[0]).unwrap_or(Type::Unknown),
                        )))
                    } else {
                        Ok(Type::Unknown)
                    };
                }
                "reveal_type" => {
                    return if arg_types.len() == 1 {
                        Ok(arg_types[0].clone())
                    } else {
                        Err(TypeError {
                            kind: TypeErrorKind::ArityMismatch { expected: 1, got: arg_types.len() },
                            span,
                        })
                    };
                }
                "assert_type" => {
                    if args.len() != 2 {
                        return Err(TypeError {
                            kind: TypeErrorKind::ArityMismatch { expected: 2, got: args.len() },
                            span,
                        });
                    }
                    let val_ty = arg_types[0].clone();
                    if self.assert_type_value_expr_supported(&args[0], &val_ty) {
                        let expected = self.expr_as_type_reporting(&args[1]);
                        let force_enum_runtime_mismatch = self.assert_type_is_enum_runtime_lookup_expr(&args[0]);
                        if let Some(exp_ty) = expected {
                            let rv = self.subst.resolve_type(&val_ty);
                            let re = self.subst.resolve_type(&exp_ty);
                            let re_concrete = Self::assert_type_expected_supported(&re);
                            if re_concrete && (force_enum_runtime_mismatch || !Self::assert_type_equivalent(&rv, &re)) {
                                self.errors.push(TypeError::mismatch(
                                    self.subst.display_type(&re),
                                    self.subst.display_type(&rv),
                                    span,
                                ));
                            }
                        }
                    }
                    return Ok(val_ty);
                }
                "TypeForm" => {
                    if args.len() != 1 {
                        return Err(TypeError {
                            kind: TypeErrorKind::ArityMismatch { expected: 1, got: args.len() },
                            span,
                        });
                    }
                    if let Some(inner) = self.expr_as_type_form_value(&args[0]) {
                        return Ok(Type::TypeType(Box::new(inner)));
                    }
                    self.errors.push(TypeError::other("invalid type expression for TypeForm", args[0].span));
                    return Ok(Type::TypeType(Box::new(Type::Any)));
                }
                "cast" => {
                    if args.len() != 2 {
                        return Err(TypeError {
                            kind: TypeErrorKind::ArityMismatch { expected: 2, got: args.len() },
                            span,
                        });
                    }
                    if let Some(target_ty) = self.cast_target_type(&args[0]) {
                        return Ok(target_ty);
                    }
                    self.errors.push(TypeError::other("invalid type expression for cast", args[0].span));
                    return Ok(Type::Unknown);
                }
                _ => {}
            }
        }

        if let ExprKind::Ident(name) = &func.kind {
            if self.type_alias_defs.contains(name.as_str()) {
                self.errors.push(TypeError::other(
                    format!("cannot instantiate type alias '{}'", name),
                    span,
                ));
                return Ok(Type::Unknown);
            }
            if let Some(alias_ty) = self.type_alias_types.get(name.as_str()) {
                let resolved_alias = self.subst.resolve_type(alias_ty);
                if matches!(resolved_alias, Type::Union(_)) {
                    self.errors.push(TypeError::other(
                        format!("cannot instantiate union type alias '{}'", name),
                        span,
                    ));
                    return Ok(Type::Unknown);
                }
            }
            if matches!(name.as_str(), "isinstance" | "issubclass") && args.len() >= 2 {
                if let ExprKind::Ident(arg_name) = &args[1].kind {
                    if self.type_alias_defs.contains(arg_name.as_str()) {
                        self.errors.push(TypeError::other(
                            format!("type alias '{}' cannot be used with {}", arg_name, name),
                            span,
                        ));
                    } else if self.type_defs.get(arg_name).is_some_and(|typedef| typedef.base_type.is_some()) {
                        self.errors.push(TypeError::other(
                            format!("NewType '{}' cannot be used with {}", arg_name, name),
                            span,
                        ));
                    } else if self.class_infos.get(arg_name.as_str()).is_some_and(|info| info.is_typeddict) {
                        self.errors.push(TypeError::other(
                            format!("TypedDict '{}' cannot be used with {}", arg_name, name),
                            span,
                        ));
                    }
                }
                if let Some(first_arg_ty) = arg_types.first() {
                    self.validate_runtime_protocol_check_arg(
                        &args[0],
                        &args[1],
                        first_arg_ty,
                        name == "issubclass",
                        args[1].span,
                    );
                }
            }
        }

        if let ExprKind::Ident(name) = &func.kind
            && let Some(sigs) = self.overloads.get(name).cloned()
        {
            let metas = self.overload_meta.get(name).cloned().unwrap_or_default();
            let has_starred_args =
                arg_is_starred[..positional_arg_types.len()].iter().any(|is_starred| *is_starred);
            let prefer_varargs = has_starred_args && metas.iter().any(|m| m.has_varargs);

            for (idx, sig) in sigs.iter().enumerate() {
                let meta = metas.get(idx).cloned();
                if prefer_varargs && meta.as_ref().is_some_and(|m| !m.has_varargs) {
                    continue;
                }
                if self.overload_signature_matches(
                    sig,
                    meta,
                    &positional_arg_types,
                    &arg_is_starred[..positional_arg_types.len()],
                    &named_kwarg_types,
                ) && let Type::Fun { ret, .. } = sig
                {
                    return Ok(ret.as_ref().clone());
                }
            }
            if let Some(expanded_ret) = self.resolve_overload_by_union_expansion(
                &sigs,
                &metas,
                &positional_arg_types,
                &arg_is_starred[..positional_arg_types.len()],
                &named_kwarg_types,
                prefer_varargs,
            ) {
                return Ok(expanded_ret);
            }
            let all_concrete = sigs.iter().all(|sig| {
                if let Type::Fun { params, .. } = sig {
                    params.iter().all(|p| !matches!(p, Type::Unknown | Type::Union(_)))
                } else {
                    false
                }
            });
            let args_simple = arg_types.iter().all(|a| {
                let r = self.subst.resolve_type(a);
                !matches!(r, Type::Tuple(_))
            });
            if all_concrete && args_simple && !sigs.is_empty() {
                self.errors.push(TypeError::other(
                    format!("no matching overload for '{}' with {} argument(s)", name, arg_types.len()),
                    span,
                ));
            }
            return Ok(Type::Unknown);
        }

        if let ExprKind::Ident(name) = &func.kind && self.deprecated_names.contains(name) {
            self.errors.push(TypeError::other(
                format!("use of deprecated symbol '{}'", name),
                span,
            ));
        }

        if func_resolved == Type::Unknown {
            return Ok(Type::Unknown);
        }

        let func_instantiated = if let Type::Fun { .. } = &func_resolved {
            self.instantiate_type(&func_resolved)
        } else {
            func_resolved.clone()
        };

        if let ExprKind::Ident(name) = &func.kind
            && let Some(meta) = self.function_meta.get(name)
            && meta.is_deprecated
        {
            self.errors.push(TypeError::other(
                format!("use of deprecated function '{}'", name),
                span,
            ));
        }
        if let ExprKind::Member { obj, field } = &func.kind
            && let ExprKind::Ident(module_name) = &obj.kind
            && let Some(path) = self.module_alias_paths.get(module_name).cloned()
            && let Some(exports) = self.load_local_module_exports(&path)
            && let Some(export) = exports.get(field)
            && !export.overloads.is_empty()
        {
            for (idx, sig) in export.overloads.iter().enumerate() {
                let meta = export.overload_meta.get(idx).cloned();
                if self.overload_signature_matches(
                    sig,
                    meta.clone(),
                    &positional_arg_types,
                    &arg_is_starred[..positional_arg_types.len()],
                    &named_kwarg_types,
                ) {
                    if meta.is_some_and(|m| m.is_deprecated) {
                        self.errors.push(TypeError::other(
                            format!("use of deprecated overload '{}.{}'", module_name, field),
                            span,
                        ));
                    }
                    break;
                }
            }
        }

        if let Type::Record { name, .. } = &func_resolved
            && let Some(class_info) = self.class_infos.get(name)
            && class_info.methods.get("__call__").is_some_and(|member| member.is_deprecated)
        {
            self.errors.push(TypeError::other(
                format!("use of deprecated method '{}.__call__'", name),
                span,
            ));
        }

        match &func_resolved {
            Type::Fun { params: declared_params, ret, .. } => {
                let errors_before_call_checks = self.errors.len();
                self.check_callable_arg_paramspec_constraints(declared_params, args, span);
                self.check_paramspec_forwarding_call_shape(declared_params, args, kwargs, span);
                let (ctor_callable, ctor_param_names, declared_params) = match declared_params.split_first() {
                    Some((Type::Literal(LiteralValue::Str(marker)), rest))
                        if marker.starts_with("__dx_ctor__") =>
                    {
                        let param_names = marker
                            .strip_prefix("__dx_ctor__|")
                            .map(|encoded| {
                                if encoded.is_empty() {
                                    Vec::new()
                                } else {
                                    encoded.split(',').map(|s| s.to_string()).collect()
                                }
                            })
                            .unwrap_or_default();
                        (true, param_names, rest)
                    }
                    _ => (false, Vec::new(), declared_params.as_slice()),
                };
                let all_ground = declared_params.iter().all(|p| !matches!(p, Type::Unknown | Type::Var(_)));
                let total_args = positional_arg_types.len() + named_kwarg_types.len();
                let variadic_any = matches!(declared_params, [Type::Unknown]);
                let annotated_callable_binding = matches!(
                    &func.kind,
                    ExprKind::Ident(name) if self.env.lookup(name).is_some_and(|binding| binding.annotated)
                );
                let callable_binding_sig = self.callable_signature_from_call_expr(func);
                if let ExprKind::Ident(name) = &func.kind
                    && let Some(binding) = self.env.lookup(name).cloned()
                {
                    self.check_binding_paramspec_forwarding(&binding, args, kwargs, span);
                }
                if let Some(sig) = self.callable_signature_from_expr(func).as_ref() {
                    self.check_callable_signature_paramspec_forwarding(sig, args, kwargs, span);
                }
                let direct_function_meta = match &func.kind {
                    ExprKind::Ident(name) => self.function_meta.get(name).cloned(),
                    _ => None,
                };
                if let Some(meta) = direct_function_meta.as_ref() {
                    self.check_direct_paramspec_forwarding_meta(meta, args, kwargs, span);
                }
                let strict_plain_callable =
                    !ctor_callable && !variadic_any && all_ground && annotated_callable_binding;
                let mut solved_arg_types = arg_types.clone();
                if ctor_callable && !variadic_any && !named_kwarg_types.is_empty()
                    && let Some(remapped) = self.remap_constructor_callable_kwargs(
                        declared_params,
                        &ctor_param_names,
                        &positional_arg_types,
                        &named_kwarg_types,
                        span,
                    )
                {
                    solved_arg_types = remapped;
                }
                if strict_plain_callable && !named_kwarg_types.is_empty()
                    && let Some((kw_name, _)) = named_kwarg_types.first()
                {
                    self.errors.push(TypeError::other(
                        format!("unexpected keyword argument '{}'", kw_name),
                        span,
                    ));
                }
                if (ctor_callable || strict_plain_callable)
                    && !variadic_any
                    && all_ground
                    && !declared_params.is_empty()
                    && total_args != declared_params.len()
                {
                    self.errors.push(TypeError::arity(declared_params.len(), total_args, span));
                } else if (ctor_callable || strict_plain_callable)
                    && !variadic_any
                    && all_ground
                    && declared_params.is_empty()
                    && total_args > 0
                {
                    self.errors.push(TypeError::arity(0, total_args, span));
                }
                if named_kwarg_types.is_empty() && positional_arg_types.len() == declared_params.len() {
                    for ((arg_ty, param_ty), arg_expr) in positional_arg_types
                        .iter()
                        .zip(declared_params.iter())
                        .zip(args.iter())
                    {
                        if let Some(type_form_match) = self.type_form_arg_matches_expr(arg_expr, param_ty) {
                            match type_form_match {
                                Ok(()) => continue,
                                Err(actual_inner) => {
                                    let Type::TypeType(expected_inner) = self.subst.resolve_type(param_ty) else {
                                        unreachable!();
                                    };
                                    self.errors.push(TypeError::mismatch(
                                        self.subst.display_type(expected_inner.as_ref()),
                                        self.subst.display_type(&actual_inner),
                                        span,
                                    ));
                                    continue;
                                }
                            }
                        }
                        let arg_resolved = self.subst.resolve_type(arg_ty);
                        let param_resolved = self.subst.resolve_type(param_ty);
                        let typevar_bound_mismatch =
                            self.typevar_bound_mismatch(param_ty, arg_ty);
                        let protocol_type_mismatch = if let (Some(proto_name), Some(value_class)) = (
                            self.instance_protocol_target_name_from_type(param_ty),
                            self.protocol_value_class_name_from_type(arg_ty),
                        ) {
                            let proto_ty = Type::Record { name: proto_name.clone(), fields: vec![] };
                            let use_direct_protocol_check =
                                self.protocol_supports_strict_instance_check(&proto_ty)
                                    || self.protocol_has_field_only_requirements(&proto_name);
                            use_direct_protocol_check
                                && !self.instance_class_satisfies_protocol(arg_ty, &value_class, &proto_ty)
                        } else {
                            false
                        };
                        let concrete_protocol_metatype_mismatch =
                            self.concrete_protocol_metatype_mismatch(param_ty, arg_ty);
                        let nominal_variance_verdict =
                            self.nominal_variance_verdict(arg_ty, param_ty);
                        let explicit_metatype_value_mismatch =
                            matches!(arg_resolved, Type::None | Type::Literal(LiteralValue::None))
                                && matches!(param_resolved, Type::TypeType(_));
                        let regular_param_mismatch =
                            !matches!(param_resolved, Type::Unknown | Type::Var(_))
                                && (explicit_metatype_value_mismatch
                                    || protocol_type_mismatch
                                    || concrete_protocol_metatype_mismatch
                                    || self.strict_container_type_mismatch(arg_ty, param_ty)
                                    || self.specialized_base_assignability_conflict(arg_ty, param_ty)
                                    || self.nominal_type_args_conflict(param_ty, arg_ty)
                                    || matches!(nominal_variance_verdict, Some(false))
                                    || (!matches!(nominal_variance_verdict, Some(true))
                                        && !assignable::is_assignable(
                                            arg_ty,
                                            param_ty,
                                            &self.subst,
                                            &self.hierarchy,
                                        )));
                        if !matches!(arg_resolved, Type::Unknown | Type::Var(_))
                            && (typevar_bound_mismatch || regular_param_mismatch)
                        {
                            let error_span = if protocol_type_mismatch {
                                self.call_end_span(span)
                            } else {
                                span
                            };
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(&param_resolved),
                                self.subst.display_type(&arg_resolved),
                                error_span,
                            ));
                        }
                    }
                    self.check_repeated_generic_param_consistency(
                        declared_params,
                        &positional_arg_types,
                        span,
                    );
                }
                if let Some(meta) = direct_function_meta.as_ref() {
                    self.check_direct_function_meta_call(
                        meta,
                        declared_params,
                        args,
                        &positional_arg_types,
                        &named_kwarg_types,
                        &arg_is_starred[..positional_arg_types.len()],
                        span,
                    );
                }

                if let Some(solved_ret) = crate::solver::solve_generic_call(
                    declared_params, ret, &solved_arg_types, &self.subst, &self.hierarchy,
                ) {
                    let (resolved_ret, _) = self.apply_simple_typevar_defaults_to_solved_return(
                        declared_params,
                        ret,
                        &solved_ret,
                    );
                    return Ok(resolved_ret);
                }

                let ret_resolved = self.subst.resolve_type(ret);
                if !matches!(&ret_resolved, Type::Var(_) | Type::Unknown) {
                    if let Some(sig) = callable_binding_sig.as_ref() {
                        let meta = OverloadSigMeta {
                            min_arity: sig
                                .params
                                .iter()
                                .filter(|param| {
                                    !param.has_default
                                        && !matches!(param.kind, ParamKind::Args | ParamKind::Kwargs)
                                })
                                .count(),
                            max_arity: None,
                            has_varargs: sig.params.iter().any(|param| matches!(param.kind, ParamKind::Args)),
                            has_varkwargs: sig.params.iter().any(|param| matches!(param.kind, ParamKind::Kwargs)),
                            varargs_index: sig.params.iter().position(|param| matches!(param.kind, ParamKind::Args)),
                            params: sig
                                .params
                                .iter()
                                .map(|param| OverloadParamMeta {
                                    name: param.name.clone(),
                                    kind: match param.kind {
                                        ParamKind::Positional => uir::ParamKind::Positional,
                                        ParamKind::PositionalOnly => uir::ParamKind::PositionalOnly,
                                        ParamKind::KeywordOnly => uir::ParamKind::KeywordOnly,
                                        ParamKind::Args => uir::ParamKind::Args,
                                        ParamKind::Kwargs => uir::ParamKind::Kwargs,
                                    },
                                    has_default: param.has_default,
                                    annotation_unpack: false,
                                    paramspec_component: None,
                                    literal_bool: None,
                                    default_bool: None,
                                })
                                .collect(),
                            generator_sig: None,
                            is_deprecated: false,
                        };
                        if self.errors.len() == errors_before_call_checks
                            && !self.overload_signature_matches(
                                &Type::Fun {
                                    params: sig.params.iter().map(|param| param.ty.clone()).collect(),
                                    effect: EffectRow::Empty,
                                    ret: Box::new(sig.ret.clone()),
                                },
                                Some(meta),
                                &positional_arg_types,
                                &arg_is_starred[..positional_arg_types.len()],
                                &named_kwarg_types,
                            )
                        {
                            self.errors.push(TypeError::other(
                                "call does not match callable signature",
                                span,
                            ));
                        }
                    }
                    return Ok(ret_resolved);
                }

                let ret_ty = Type::Var(self.fresh.fresh_type_var());
                let effect = if let Some(ambient) = &self.ambient_effect {
                    ambient.clone()
                } else {
                    EffectRow::Var(self.fresh.fresh_effect_var())
                };
                let expected = Type::Fun {
                    params: arg_types.clone(),
                    effect,
                    ret: Box::new(ret_ty.clone()),
                };
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                let unify_ok = u.unify(&func_instantiated, &expected, span).is_ok();

                if unify_ok {
                    Ok(ret_ty)
                } else {
                    Ok(ret.as_ref().clone())
                }
            }
            Type::Var(_) => {
                let ret_ty = Type::Var(self.fresh.fresh_type_var());
                let effect = if let Some(ambient) = &self.ambient_effect {
                    ambient.clone()
                } else {
                    EffectRow::Var(self.fresh.fresh_effect_var())
                };
                let expected = Type::Fun {
                    params: arg_types,
                    effect,
                    ret: Box::new(ret_ty.clone()),
                };
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                match u.unify(&func_ty, &expected, span) {
                    Ok(()) => Ok(ret_ty),
                    Err(_) => Ok(Type::Unknown),
                }
            }
            _ => Ok(Type::Unknown),
        }
    }
}
