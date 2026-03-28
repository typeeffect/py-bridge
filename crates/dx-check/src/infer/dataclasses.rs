use super::*;

impl Checker {
    pub(super) fn dataclass_synthesized_hashability(&self, class_name: &str) -> Option<bool> {
        let class_info = self.class_infos.get(class_name)?;
        if !class_info.is_dataclass || class_info.methods.contains_key("__hash__") {
            return None;
        }
        if class_info.dataclass_unsafe_hash || class_info.dataclass_frozen {
            return Some(true);
        }
        if class_info.dataclass_eq {
            return Some(false);
        }
        None
    }

    pub(super) fn check_dataclass_field_order(&mut self, class: &ClassDef, dataclass_span: Span) {
        if self.class_infos.get(&class.name).is_some_and(|info| !info.dataclass_init) {
            return;
        }
        let uses_kw_only = class.body.iter().any(|stmt| match &stmt.kind {
            StmtKind::Assign { type_annot: Some(annot), value, .. } => {
                Self::annot_is_kw_only_marker(annot) || Self::field_mentions_kw_only(value)
            }
            _ => false,
        });
        if uses_kw_only {
            return;
        }
        let mut first_default: Option<(Span, String)> = None;
        for stmt in &class.body {
            let StmtKind::Assign { target, type_annot, value } = &stmt.kind else { continue; };
            let Pattern::Name(name, _) = target else { continue; };
            let Some(annot) = type_annot else { continue; };
            if Self::annot_contains_classvar(annot) || Self::field_is_excluded_from_init(value) {
                continue;
            }
            let is_annot_only = matches!(value.kind, ExprKind::None) && value.span == stmt.span;
            let has_default = !is_annot_only && Self::field_has_default_value(value);
            if has_default {
                first_default.get_or_insert((stmt.span, name.clone()));
                continue;
            }
            if let Some((default_span, _)) = first_default {
                self.errors.push(TypeError::other(
                    "dataclass field with default should follow fields without defaults",
                    dataclass_span,
                ));
                self.errors.push(TypeError::other(
                    "dataclass field with default should follow fields without defaults",
                    default_span,
                ));
                self.errors.push(TypeError::other(
                    "dataclass field with no default cannot follow a field with default",
                    stmt.span,
                ));
                break;
            }
        }
    }

    pub(super) fn check_dataclass_default_factories(&mut self, class: &ClassDef) {
        let class_name = class.name.clone();
        for stmt in &class.body {
            let StmtKind::Assign { target, type_annot, value, .. } = &stmt.kind else { continue; };
            let Pattern::Name(field_name, _) = target else { continue; };
            let Some(annot) = type_annot else { continue; };
            let ExprKind::Call { func, kwargs, .. } = &value.kind else { continue; };
            let is_field_call = matches!(&func.kind, ExprKind::Ident(name) if name == "field")
                || kwargs.iter().any(|(name, _)| name == "converter");
            if !is_field_call {
                continue;
            }
            let expected_input_ty = self
                .class_infos
                .get(&class_name)
                .and_then(|info| info.fields.get(field_name))
                .and_then(|field| field.assignment_ty.clone());
            if let Some((_, default_expr)) = kwargs.iter().find(|(name, _)| name == "default")
                && let Some(expected_ty) = expected_input_ty.as_ref()
            {
                let actual_ty = self.infer_expr(default_expr).unwrap_or(Type::Unknown);
                let expected_ty = self.subst.resolve_type(expected_ty);
                let actual_ty = self.subst.resolve_type(&actual_ty);
                if !matches!(expected_ty, Type::Unknown | Type::Var(_))
                    && !matches!(actual_ty, Type::Unknown | Type::Var(_))
                    && !assignable::is_assignable(&actual_ty, &expected_ty, &self.subst, &self.hierarchy)
                {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&expected_ty),
                        self.subst.display_type(&actual_ty),
                        stmt.span,
                    ));
                }
            }
            let Some((_, factory_expr)) = kwargs.iter().find(|(name, _)| name == "default_factory") else {
                continue;
            };
            let expected_ty = expected_input_ty.unwrap_or_else(|| self.resolve_type_annot(annot).unwrap_or(Type::Unknown));
            if matches!(expected_ty, Type::Unknown | Type::Var(_)) {
                continue;
            }
            let factory_ty = self.infer_expr(factory_expr).unwrap_or(Type::Unknown);
            let Type::Fun { ret, .. } = self.subst.resolve_type(&factory_ty) else {
                continue;
            };
            let actual_ty = self.subst.resolve_type(ret.as_ref());
            if matches!(actual_ty, Type::Unknown | Type::Var(_)) {
                continue;
            }
            if !assignable::is_assignable(&actual_ty, &expected_ty, &self.subst, &self.hierarchy) {
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&expected_ty),
                    self.subst.display_type(&actual_ty),
                    stmt.span,
                ));
            }
        }
    }

    pub(super) fn check_dataclass_converters(&mut self, class: &ClassDef) {
        for stmt in &class.body {
            let StmtKind::Assign { value, .. } = &stmt.kind else { continue; };
            let ExprKind::Call { kwargs, .. } = &value.kind else { continue; };
            let Some((_, converter_expr)) = kwargs.iter().find(|(name, _)| name == "converter") else {
                continue;
            };
            let Some(converter_name) = self.dataclass_converter_name(converter_expr) else {
                continue;
            };
            let known_local = converter_name == "dict"
                || self.function_meta.contains_key(converter_name)
                || self.overloads.contains_key(converter_name)
                || self.class_infos.contains_key(converter_name);
            if known_local && self.dataclass_converter_input_type(converter_expr).is_none() {
                self.errors.push(TypeError::other("invalid dataclass converter", stmt.span));
            }
        }
    }

    fn dataclass_converter_name<'a>(&self, expr: &'a Expr) -> Option<&'a str> {
        match &expr.kind {
            ExprKind::Ident(name) => Some(name.as_str()),
            ExprKind::Member { field, .. } => Some(field.as_str()),
            _ => None,
        }
    }

    fn dataclass_converter_input_type(&self, expr: &Expr) -> Option<Type> {
        let name = self.dataclass_converter_name(expr)?;
        if name == "dict" {
            return Some(Type::Unknown);
        }
        if let (Some(binding), Some(meta)) = (self.env.lookup(name), self.function_meta.get(name))
            && let Some(param_ty) = self.converter_input_from_callable(&binding.ty, meta)
        {
            return Some(param_ty);
        }
        if let (Some(overloads), Some(metas)) = (self.overloads.get(name), self.overload_meta.get(name)) {
            let mut params = Vec::new();
            for (overload_ty, meta) in overloads.iter().zip(metas.iter()) {
                if let Some(param_ty) = self.converter_input_from_callable(overload_ty, meta) {
                    params.push(param_ty);
                }
            }
            if let Some(first) = params.first().cloned() {
                if params.len() == 1 {
                    return Some(first);
                }
                return Some(Type::Union(params));
            }
        }
        let class_info = self.class_infos.get(name)?;
        self.converter_input_from_class(class_info)
    }

    fn converter_input_from_callable(&self, ty: &Type, meta: &OverloadSigMeta) -> Option<Type> {
        let Type::Fun { params, .. } = ty else {
            return None;
        };
        let mut first: Option<(Type, usize, uir::ParamKind)> = None;
        for (idx, (param_ty, param_meta)) in params.iter().zip(meta.params.iter()).enumerate() {
            match param_meta.kind {
                uir::ParamKind::Positional | uir::ParamKind::PositionalOnly | uir::ParamKind::Args => {
                    first = Some((param_ty.clone(), idx, param_meta.kind));
                    break;
                }
                uir::ParamKind::KeywordOnly | uir::ParamKind::Kwargs => {}
            }
        }
        let (param_ty, idx, kind) = first?;
        if kind != uir::ParamKind::Args {
            for later in meta.params.iter().skip(idx + 1) {
                let optional = later.has_default
                    || matches!(later.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs);
                if !optional {
                    return None;
                }
            }
        }
        Some(param_ty)
    }

    fn converter_input_from_class(&self, class_info: &ClassInfo) -> Option<Type> {
        let params = if class_info.has_explicit_init {
            &class_info.explicit_init_params
        } else if class_info.has_explicit_new {
            &class_info.explicit_new_params
        } else {
            return None;
        };
        let kinds = if class_info.has_explicit_init {
            &class_info.explicit_init_param_kinds
        } else {
            &class_info.explicit_new_param_kinds
        };
        let defaults = if class_info.has_explicit_init {
            &class_info.explicit_init_param_has_default
        } else {
            &class_info.explicit_new_param_has_default
        };
        let mut first: Option<(Type, usize, ParamKind)> = None;
        for (idx, (param_ty, kind)) in params.iter().zip(kinds.iter()).enumerate() {
            match kind {
                ParamKind::Positional | ParamKind::PositionalOnly | ParamKind::Args => {
                    first = Some((param_ty.clone(), idx, *kind));
                    break;
                }
                ParamKind::KeywordOnly | ParamKind::Kwargs => {}
            }
        }
        let (param_ty, idx, kind) = first?;
        if kind != ParamKind::Args {
            for (later_kind, has_default) in kinds.iter().zip(defaults.iter()).skip(idx + 1) {
                let optional = *has_default || matches!(later_kind, ParamKind::Args | ParamKind::Kwargs);
                if !optional {
                    return None;
                }
            }
        }
        Some(param_ty)
    }

    pub(super) fn check_dataclass_unannotated_fields(&mut self, class: &ClassDef) {
        for stmt in &class.body {
            let StmtKind::Assign { type_annot, value, .. } = &stmt.kind else { continue; };
            if type_annot.is_some() {
                continue;
            }
            let ExprKind::Call { func, .. } = &value.kind else { continue; };
            if matches!(&func.kind, ExprKind::Ident(name) if name == "field") {
                self.errors.push(TypeError::other(
                    "dataclass field() requires a type annotation",
                    stmt.span,
                ));
            }
        }
    }

    pub(super) fn check_dataclass_mutable_defaults(&mut self, class: &ClassDef) {
        for stmt in &class.body {
            let StmtKind::Assign { type_annot, value, .. } = &stmt.kind else { continue; };
            let Some(annot) = type_annot else { continue; };
            if Self::annot_contains_classvar(annot) || Self::field_is_excluded_from_init(value) {
                continue;
            }
            let is_mutable_default = matches!(
                value.kind,
                ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_)
            );
            if is_mutable_default {
                self.errors.push(TypeError::other(
                    "dataclass field has a mutable default value",
                    stmt.span,
                ));
            }
        }
    }

    pub(super) fn check_dataclass_post_init(&mut self, class: &ClassDef) {
        let mut initvars = Vec::new();
        for base in &class.bases {
            let base_name = match &base.kind {
                ExprKind::Ident(name) => Some(name.as_str()),
                ExprKind::Index { obj, .. } => match &obj.kind {
                    ExprKind::Ident(name) => Some(name.as_str()),
                    _ => None,
                },
                _ => None,
            };
            let Some(base_name) = base_name else { continue; };
            let Some(base_info) = self.class_infos.get(base_name) else { continue; };
            if !base_info.is_dataclass {
                continue;
            }
            initvars.extend(
                base_info.field_order.iter().filter_map(|field_name| {
                    let member = base_info.fields.get(field_name)?;
                    if member.include_in_init && matches!(member.ty, Type::Unknown) {
                        Some((field_name.clone(), member.ty.clone()))
                    } else {
                        None
                    }
                }),
            );
        }
        initvars.extend(class.body.iter().filter_map(|stmt| {
            let StmtKind::Assign { target, type_annot, .. } = &stmt.kind else { return None; };
            let Pattern::Name(name, _) = target else { return None; };
            let annot = type_annot.as_ref()?;
            match &annot.kind {
                TypeAnnotKind::Named(n) if n == "InitVar" => Some((name.clone(), Type::Unknown)),
                TypeAnnotKind::Subscript { name: n, args } if n == "InitVar" && args.len() == 1 => {
                    Some((name.clone(), self.resolve_type_annot(&args[0]).unwrap_or(Type::Unknown)))
                }
                _ => None,
            }
        }));
        if initvars.is_empty() {
            return;
        }

        for stmt in &class.body {
            let fun = match &stmt.kind {
                StmtKind::FunDef(fun) if fun.name == "__post_init__" => Some(fun),
                StmtKind::Decorated { inner, .. } => match &inner.kind {
                    StmtKind::FunDef(fun) if fun.name == "__post_init__" => Some(fun),
                    _ => None,
                },
                _ => None,
            };
            let Some(fun) = fun else { continue; };
            let actual = fun.params.iter().skip(1).collect::<Vec<_>>();
            if actual.len() != initvars.len() {
                self.errors.push(TypeError::other(
                    format!(
                        "__post_init__ expected {} InitVar parameters, got {}",
                        initvars.len(),
                        actual.len()
                    ),
                    fun.span,
                ));
                continue;
            }
            for (param, (_, expected_ty)) in actual.iter().zip(initvars.iter()) {
                let actual_ty = param
                    .type_annot
                    .as_ref()
                    .and_then(|annot| self.resolve_type_annot(annot).ok())
                    .unwrap_or(Type::Unknown);
                let expected_ty = self.subst.resolve_type(expected_ty);
                let actual_ty = self.subst.resolve_type(&actual_ty);
                if matches!(expected_ty, Type::Unknown | Type::Var(_))
                    || matches!(actual_ty, Type::Unknown | Type::Var(_))
                {
                    continue;
                }
                if !assignable::is_assignable(&actual_ty, &expected_ty, &self.subst, &self.hierarchy) {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&expected_ty),
                        self.subst.display_type(&actual_ty),
                        param.span,
                    ));
                }
            }
        }
    }

    pub(super) fn check_dataclass_frozen_inheritance(
        &mut self,
        class: &ClassDef,
        dataclass_span: Span,
    ) {
        let Some(class_info) = self.class_infos.get(&class.name) else {
            return;
        };
        for base_name in &class_info.bases {
            let Some(base_info) = self.class_infos.get(base_name) else { continue; };
            if !base_info.is_dataclass {
                continue;
            }
            if class_info.dataclass_frozen != base_info.dataclass_frozen {
                let msg = if class_info.dataclass_frozen {
                    "frozen dataclass cannot inherit from non-frozen dataclass"
                } else {
                    "non-frozen dataclass cannot inherit from frozen dataclass"
                };
                self.errors.push(TypeError::other(msg, dataclass_span));
                self.errors.push(TypeError::other(msg, class.span));
                break;
            }
        }
    }

    pub(super) fn check_dataclass_slots(&mut self, class: &ClassDef, dataclass_span: Span) {
        let Some(class_info) = self.class_infos.get(&class.name) else {
            return;
        };
        let explicit_slots = class.body.iter().any(|stmt| {
            matches!(
                &stmt.kind,
                StmtKind::Assign { target: Pattern::Name(name, _), .. } if name == "__slots__"
            )
        });
        if class_info.dataclass_slots && explicit_slots {
            self.errors.push(TypeError::other(
                "dataclass(slots=True) cannot be used when __slots__ is already defined",
                dataclass_span,
            ));
            self.errors.push(TypeError::other(
                "dataclass(slots=True) cannot be used when __slots__ is already defined",
                class.span,
            ));
        }
    }

    pub(super) fn check_dataclass_inherited_field_kind_conflicts(&mut self, class: &ClassDef) {
        let Some(class_info) = self.class_infos.get(&class.name) else {
            return;
        };
        for stmt in &class.body {
            let StmtKind::Assign { target, type_annot, .. } = &stmt.kind else { continue; };
            let Pattern::Name(name, _) = target else { continue; };
            let Some(annot) = type_annot else { continue; };
            let local_is_classvar = Self::annot_contains_classvar(annot);
            for base_name in &class_info.bases {
                let Some(base_info) = self.class_infos.get(base_name) else { continue; };
                let Some(base_field) = base_info.fields.get(name) else { continue; };
                if base_field.is_classvar != local_is_classvar {
                    self.errors.push(TypeError::other(
                        format!(
                            "dataclass field '{}' cannot override a {} field with a {} field",
                            name,
                            if base_field.is_classvar { "ClassVar" } else { "instance" },
                            if local_is_classvar { "ClassVar" } else { "instance" },
                        ),
                        stmt.span,
                    ));
                    break;
                }
            }
        }
    }
}

impl Checker {
    pub(super) fn field_mentions_kw_only(value: &Expr) -> bool {
        match &value.kind {
            ExprKind::Call { func, kwargs, .. } => {
                matches!(&func.kind, ExprKind::Ident(name) if name == "field")
                    && kwargs.iter().any(|(name, _)| name == "kw_only")
            }
            _ => false,
        }
    }

    pub(super) fn annot_is_kw_only_marker(annot: &TypeAnnot) -> bool {
        matches!(&annot.kind, TypeAnnotKind::Named(name) if name == "KW_ONLY")
    }
}
