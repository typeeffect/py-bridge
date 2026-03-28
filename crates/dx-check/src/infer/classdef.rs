use super::*;

impl Checker {
    fn check_constructor_signature_consistency(&mut self, class: &ClassDef) {
        let Some(class_info) = self.class_infos.get(&class.name).cloned() else {
            return;
        };
        if class_info.has_explicit_new
            && class_info.explicit_new_returns_instance
            && class_info.has_explicit_init
            && !class_info.explicit_new_has_varargs
            && !class_info.explicit_new_has_varkwargs
            && !class_info.explicit_init_has_varargs
            && !class_info.explicit_init_has_varkwargs
        {
            let consistent = class_info.explicit_new_param_kinds == class_info.explicit_init_param_kinds
                && class_info.explicit_new_params.len() == class_info.explicit_init_params.len()
                && class_info.explicit_new_params.iter().zip(class_info.explicit_init_params.iter())
                    .all(|(new_ty, init_ty)| Self::assert_type_equivalent(new_ty, init_ty));
            if !consistent {
                if let Some(init_stmt) = class.body.iter().find(|stmt| {
                    matches!(&stmt.kind, StmtKind::FunDef(fun) if fun.name == "__init__")
                        || matches!(&stmt.kind, StmtKind::Decorated { inner, .. }
                            if matches!(&inner.kind, StmtKind::FunDef(fun) if fun.name == "__init__"))
                }) {
                    self.errors.push(TypeError::other(
                        "__new__ and __init__ have inconsistent signatures",
                        init_stmt.span,
                    ));
                }
            }
        }
        if class_info.has_explicit_new
            && class_info.has_explicit_init
            && !class_info.explicit_new_has_varargs
            && !class_info.explicit_new_has_varkwargs
            && !class_info.explicit_init_has_varargs
            && !class_info.explicit_init_has_varkwargs
            && let (Some(new_stmt), Some(init_stmt)) = (
                self.find_class_method_stmt(class, "__new__"),
                self.find_class_method_stmt(class, "__init__"),
            )
            && let (Some(new_fun), Some(init_fun)) = (
                self.class_method_fundef(new_stmt),
                self.class_method_fundef(init_stmt),
            )
            && new_fun.params.len() > 1
            && init_fun.params.len() > 1
        {
            let new_params = &new_fun.params[1..];
            let init_params = &init_fun.params[1..];
            let syntactic_consistent = new_params.len() == init_params.len()
                && new_params.iter().zip(init_params.iter()).all(|(new_param, init_param)| {
                    new_param.kind == init_param.kind
                        && match (&new_param.type_annot, &init_param.type_annot) {
                            (Some(new_annot), Some(init_annot)) => {
                                match (
                                    self.resolve_type_annot(new_annot),
                                    self.resolve_type_annot(init_annot),
                                ) {
                                    (Ok(new_ty), Ok(init_ty)) => Self::assert_type_equivalent(&new_ty, &init_ty),
                                    _ => true,
                                }
                            }
                            (None, None) => true,
                            _ => false,
                        }
                });
            if !syntactic_consistent {
                self.errors.push(TypeError::other(
                    "__new__ and __init__ have inconsistent signatures",
                    init_stmt.span,
                ));
            }
        }
    }

    pub(super) fn check_classdef(&mut self, class: &ClassDef) -> Result<(), TypeError> {
        self.check_classdef_with_dataclass_span(class, None)
    }

    pub(super) fn check_classdef_with_dataclass_span(
        &mut self,
        class: &ClassDef,
        dataclass_span_override: Option<Span>,
    ) -> Result<(), TypeError> {
        let local_class_generic_names = self.class_declared_generic_names(class);
        let mut outer_forbidden_generic_names = self.current_class_generic_names();
        outer_forbidden_generic_names.extend(self.current_function_generic_names());
        for local in &local_class_generic_names {
            outer_forbidden_generic_names.remove(local);
        }
        self.validate_typevartuple_param_list(&class.type_params, class.span);
        let module_type_var_names = self.module_type_var_names.clone();
        self.validate_pep695_type_param_annots(
            &class.type_param_annots,
            &module_type_var_names,
            &outer_forbidden_generic_names,
        );
        let pep695_class_defs = if class.type_param_annots.is_empty() {
            Vec::new()
        } else {
            self.pep695_type_param_defs_from_annots(&class.type_param_annots)
        };
        let class_scope_type_params = if !pep695_class_defs.is_empty() {
            pep695_class_defs
        } else if let Some(class_info) = self.class_infos.get(&class.name) {
            if class_info.is_dataclass && !class_info.type_params.is_empty() {
                class_info.type_params.clone()
            } else {
                class.type_params
                    .iter()
                    .map(|tp| {
                        let (clean_name, kind) = if tp.starts_with("**") {
                            (tp[2..].to_string(), TypeVarKind::ParamSpec)
                        } else if tp.starts_with('*') {
                            (tp[1..].to_string(), TypeVarKind::TypeVarTuple)
                        } else {
                            (tp.clone(), TypeVarKind::TypeVar)
                        };
                        TypeVarDef {
                            id: self.fresh.fresh_type_var(),
                            name: clean_name,
                            kind,
                            upper_bound: None,
                            constraints: vec![],
                            variance: Variance::Inferred,
                            default: None,
                        }
                    })
                    .collect::<Vec<_>>()
            }
        } else {
            class.type_params
                .iter()
                .map(|tp| {
                    let (clean_name, kind) = if tp.starts_with("**") {
                        (tp[2..].to_string(), TypeVarKind::ParamSpec)
                    } else if tp.starts_with('*') {
                        (tp[1..].to_string(), TypeVarKind::TypeVarTuple)
                    } else {
                        (tp.clone(), TypeVarKind::TypeVar)
                    };
                    TypeVarDef {
                        id: self.fresh.fresh_type_var(),
                        name: clean_name,
                        kind,
                        upper_bound: None,
                        constraints: vec![],
                        variance: Variance::Inferred,
                        default: None,
                    }
                })
                .collect::<Vec<_>>()
        };
        let mut saved_class_type_vars: Vec<(String, Option<(TypeVarId, TypeVarKind)>)> = Vec::new();
        let mut class_type_var_ids: Vec<TypeVarId> = Vec::new();
        for tp_def in class_scope_type_params {
            let prev = self.type_vars.insert(tp_def.name.clone(), (tp_def.id, tp_def.kind));
            saved_class_type_vars.push((tp_def.name.clone(), prev));
            self.type_var_defs.insert(tp_def.id, tp_def.clone());
            self.subst.frozen.insert(tp_def.id);
            class_type_var_ids.push(tp_def.id);
            self.env.bind_type_param(tp_def.name, Type::Var(tp_def.id));
        }

        match &class.kind {
            ClassKind::Regular => {
                let mut kw_idx = 0usize;
                while kw_idx + 2 < class.bases.len() {
                    if matches!(&class.bases[kw_idx].kind, ExprKind::Ident(name) if name == "metaclass")
                        && matches!(&class.bases[kw_idx + 1].kind, ExprKind::Ident(eq) if eq == "=")
                        && matches!(&class.bases[kw_idx + 2].kind, ExprKind::Index { .. })
                    {
                        self.errors.push(TypeError::other(
                            "generic metaclasses are not supported",
                            class.bases[kw_idx + 2].span,
                        ));
                    }
                    kw_idx += 1;
                }
                let uses_explicit_type_param_syntax =
                    !class.type_params.is_empty() || !class.type_param_annots.is_empty();
                let mut allowed_base_typevars = if uses_explicit_type_param_syntax {
                    HashSet::new()
                } else {
                    self.module_type_var_names.clone()
                };
                allowed_base_typevars.extend(local_class_generic_names.iter().cloned());
                for forbidden in &outer_forbidden_generic_names {
                    allowed_base_typevars.remove(forbidden);
                }
                let base_names: Vec<String> = class.bases.iter().filter_map(|base| {
                    self.validate_self_usage_in_expr_type_context(base, false);
                    self.validate_typevar_scope_in_expr_type_context(
                        base,
                        &allowed_base_typevars,
                        &outer_forbidden_generic_names,
                    );
                    match &base.kind {
                        ExprKind::Ident(name) => Some(name.clone()),
                        ExprKind::Index { obj, .. } => {
                            if let ExprKind::Ident(name) = &obj.kind {
                                Some(name.clone())
                            } else { None }
                        }
                        ExprKind::Call { func, .. } => {
                            if let ExprKind::Ident(name) = &func.kind {
                                Some(name.clone())
                            } else { None }
                        }
                        _ => None,
                    }
                }).collect();
                self.hierarchy.add(&class.name, &base_names);

                for base in &base_names {
                    if self.final_classes.contains(base) {
                        self.errors.push(TypeError::other(
                            format!("cannot inherit from final class '{}'", base),
                            class.span,
                        ));
                    }
                    if let Some(base_info) = self.class_infos.get(base)
                        && base_info.is_enum
                        && base_info.fields.iter().any(|(_, member)| {
                            matches!(
                                self.subst.resolve_type(&member.ty),
                                Type::Record { ref name, .. } if name == base
                            )
                        })
                    {
                        self.errors.push(TypeError::other(
                            format!("'{}' is implicitly final", base),
                            class.span,
                        ));
                    }
                    if self.type_defs.get(base).is_some_and(|typedef| typedef.base_type.is_some()) {
                        self.errors.push(TypeError::other(
                            "cannot subclass a NewType",
                            class.span,
                        ));
                    }
                }

                for base in &base_names {
                    if self.type_alias_defs.contains(base) {
                        self.errors.push(TypeError::other(
                            format!("cannot use type alias '{}' as base class", base),
                            class.span,
                        ));
                    }
                }
                self.validate_typevartuple_base_args(class);
                self.check_generic_protocol_args(class);
                self.check_conflicting_generic_base_specializations(class);
                self.check_pep695_generic_conflict(class);
                if self.class_infos.get(&class.name).is_some_and(|info| info.is_protocol) {
                    for base in &base_names {
                        if base == "Protocol" || self.is_known_protocol_base_name(base) {
                            continue;
                        }
                        if !self.class_infos.get(base).is_some_and(|info| info.is_protocol) {
                            self.errors.push(TypeError::other(
                                format!("'{}' is not a protocol", base),
                                class.span,
                            ));
                        }
                    }
                }

                for base in &class.bases {
                    let _ = self.infer_expr(base);
                }

                self.check_namedtuple_definition(class);
                if self.class_infos.get(&class.name).is_some_and(|info| info.is_typeddict) {
                    self.check_typeddict_definition(class);
                } else {
                    for stmt in &class.body {
                        if let StmtKind::Assign { type_annot: Some(annot), .. } = &stmt.kind
                            && Self::annot_contains_required_notrequired(annot)
                        {
                            self.errors.push(TypeError::other(
                                "Required and NotRequired are only allowed in TypedDict item annotations",
                                annot.span,
                            ));
                        }
                    }
                }
                if self.class_infos.get(&class.name).is_some_and(|info| info.is_dataclass) {
                    self.check_dataclass_slots(class, dataclass_span_override.unwrap_or(class.span));
                    self.check_dataclass_frozen_inheritance(class, dataclass_span_override.unwrap_or(class.span));
                    self.check_dataclass_field_order(class, dataclass_span_override.unwrap_or(class.span));
                    self.check_dataclass_post_init(class);
                    self.check_dataclass_inherited_field_kind_conflicts(class);
                    self.check_dataclass_mutable_defaults(class);
                    self.check_dataclass_unannotated_fields(class);
                    self.check_dataclass_converters(class);
                    self.check_dataclass_default_factories(class);
                }
                self.check_invalid_init_self_annotation(class);

                if self.class_infos.get(&class.name).is_some_and(|info| info.is_enum) {
                    self.check_enum_definition(class, &base_names);
                }

                let is_typeddict = base_names.iter().any(|b| b == "TypedDict");
                let mut fields = Vec::new();
                for stmt in &class.body {
                    if let StmtKind::Assign { target, type_annot, value } = &stmt.kind {
                        if let Pattern::Name(name, _) = target {
                            let ty = if let Some(annot) = type_annot {
                                self.resolve_type_annot_reporting(annot)
                            } else {
                                self.infer_expr(value).unwrap_or(Type::Unknown)
                            };
                            let is_annot_only = matches!(value.kind, ExprKind::None) && value.span == stmt.span;
                            let has_default = if is_typeddict {
                                !is_annot_only
                            } else {
                                !is_annot_only && Self::field_has_default_value(value)
                            };
                            fields.push(FieldDef {
                                name: name.clone(),
                                ty,
                                has_default,
                            });
                        }
                    }
                }

                let is_dataclass = self
                    .class_infos
                    .get(&class.name)
                    .is_some_and(|info| info.is_dataclass);
                let mut class_finals = Vec::new();
                for stmt in &class.body {
                    if let StmtKind::Assign { target, type_annot, .. } = &stmt.kind {
                        if let Pattern::Name(name, _) = target {
                            if let Some(annot) = type_annot {
                                if Self::annot_contains_final(annot) {
                                    class_finals.push(name.clone());
                                    let is_annot_only = matches!(&stmt.kind, StmtKind::Assign { value, .. } if matches!(value.kind, ExprKind::None) && value.span == stmt.span);
                                    if !is_dataclass
                                        && is_annot_only
                                        && !self.class_init_assigns_field(class, name)
                                    {
                                        self.errors.push(TypeError::other(
                                            "Final field is missing initialization",
                                            stmt.span,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                if !class_finals.is_empty() {
                    self.final_fields.insert(class.name.clone(), class_finals);
                }

                {
                    let mut methods = Vec::new();
                    for stmt in &class.body {
                        match &stmt.kind {
                            StmtKind::FunDef(fun) => methods.push(fun.name.clone()),
                            StmtKind::Decorated { inner, .. } => {
                                if let StmtKind::FunDef(fun) = &inner.kind {
                                    methods.push(fun.name.clone());
                                }
                            }
                            _ => {}
                        }
                    }
                    for parent in &base_names {
                        if let Some(parent_methods) = self.class_methods.get(parent).cloned() {
                            for m in parent_methods {
                                if !methods.contains(&m) {
                                    methods.push(m);
                                }
                            }
                        }
                    }
                    if !methods.is_empty() {
                        self.class_methods.insert(class.name.clone(), methods);
                    }
                }

                for parent in &base_names {
                    if let Some(parent_finals) = self.final_fields.get(parent).cloned() {
                        for stmt in &class.body {
                            if let StmtKind::Assign { target, .. } = &stmt.kind {
                                if let Pattern::Name(name, _) = target {
                                    if parent_finals.contains(name) && !name.starts_with("__") {
                                        self.errors.push(TypeError::other(
                                            format!("cannot override Final field '{}' from '{}'", name, parent),
                                            stmt.span,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }

                {
                    // Skip only dynamic bases that are explicitly rooted in
                    // `Any`. Ordinary classes are typically assignable to
                    // `Any`, so `is_subclass(_, "Any")` is far too broad here
                    // and suppresses real @override diagnostics like "method
                    // doesn't exist in base".
                    let any_base_is_any = base_names.iter().any(|b| {
                        b == "Any"
                            || self
                                .class_infos
                                .get(b)
                                .is_some_and(|info| info.bases.iter().any(|base| base == "Any"))
                    });
                    if !any_base_is_any && !base_names.is_empty() {
                        for stmt in &class.body {
                            let (decorators, fun, inner_span) = match &stmt.kind {
                                StmtKind::Decorated { decorators, inner } => {
                                    if let StmtKind::FunDef(fun) = &inner.kind {
                                        (decorators.as_slice(), fun, inner.span)
                                    } else { continue; }
                                }
                                _ => continue,
                            };
                            let has_override = decorators.iter().any(|d| {
                                matches!(&d.kind, ExprKind::Ident(n) if n == "override")
                            });
                            if !has_override { continue; }
                            let mut found_in_parent = false;
                            for parent in &base_names {
                                if let Some(parent_info) = self.class_infos.get(parent) {
                                    if parent_info.methods.contains_key(&fun.name)
                                        || parent_info.fields.get(&fun.name).is_some_and(|field| field.is_property)
                                    {
                                        found_in_parent = true;
                                        break;
                                    }
                                }
                                if let Some(parent_methods) = self.class_methods.get(parent) {
                                    if parent_methods.contains(&fun.name) {
                                        found_in_parent = true;
                                        break;
                                    }
                                }
                                if !self.class_methods.contains_key(parent) && !self.class_infos.contains_key(parent) {
                                    found_in_parent = true;
                                    break;
                                }
                            }
                            if !found_in_parent {
                                let msg = format!("method '{}' is marked @override but no base class has this method", fun.name);
                                let first_overload = class.body.iter().find_map(|overload_stmt| {
                                    let StmtKind::Decorated { decorators, inner } = &overload_stmt.kind else {
                                        return None;
                                    };
                                    let StmtKind::FunDef(overload_fun) = &inner.kind else {
                                        return None;
                                    };
                                    if overload_fun.name != fun.name {
                                        return None;
                                    }
                                    if decorators.iter().any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "overload")) {
                                        Some((overload_stmt.span, inner.span))
                                    } else {
                                        None
                                    }
                                });
                                if let Some((overload_stmt_span, overload_def_span)) = first_overload {
                                    self.errors.push(TypeError::other(&msg, overload_stmt_span));
                                    self.errors.push(TypeError::other(&msg, overload_def_span));
                                }
                                for d in decorators {
                                    if matches!(&d.kind, ExprKind::Ident(n) if n == "override") {
                                        self.errors.push(TypeError::other(&msg, d.span));
                                    }
                                }
                                self.errors.push(TypeError::other(&msg, inner_span));
                            }
                        }
                    }
                }

                {
                    let mut final_meths = Vec::new();
                    for stmt in &class.body {
                        if let StmtKind::Decorated { decorators, inner } = &stmt.kind {
                            if let StmtKind::FunDef(fun) = &inner.kind {
                                let is_final_method = decorators.iter().any(|d| {
                                    matches!(&d.kind, ExprKind::Ident(n) if n == "final")
                                        || matches!(&d.kind, ExprKind::Member { obj, field }
                                            if field == "final" && matches!(&obj.kind, ExprKind::Ident(m) if m == "typing"))
                                });
                                if is_final_method {
                                    final_meths.push(fun.name.clone());
                                }
                            }
                        }
                    }
                    for parent in &base_names {
                        if let Some(parent_finals) = self.final_methods.get(parent).cloned() {
                            for m in parent_finals {
                                if !final_meths.contains(&m) {
                                    final_meths.push(m);
                                }
                            }
                        }
                    }
                    if !final_meths.is_empty() {
                        self.final_methods.insert(class.name.clone(), final_meths);
                    }
                }

                let mut reported_class_level_final_override = false;
                let class_uses_override_decorators = class.body.iter().any(|stmt| {
                    matches!(&stmt.kind, StmtKind::Decorated { decorators, .. }
                        if decorators.iter().any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "override")))
                });
                for parent in &base_names {
                    if let Some(parent_finals) = self.final_methods.get(parent).cloned() {
                        let mut seen_first_overload: std::collections::HashSet<String> = std::collections::HashSet::new();
                        for stmt in &class.body {
                            let (is_overload, overload_has_final, method_info) = match &stmt.kind {
                                StmtKind::FunDef(fun) => (false, false, Some((&fun.name, vec![stmt.span]))),
                                StmtKind::Decorated { decorators, inner } => {
                                    let is_ovl = decorators.iter().any(|d|
                                        matches!(&d.kind, ExprKind::Ident(n) if n == "overload"));
                                    let has_final = decorators.iter().any(|d|
                                        matches!(&d.kind, ExprKind::Ident(n) if n == "final"));
                                    if let StmtKind::FunDef(fun) = &inner.kind {
                                        let mut spans = vec![inner.span];
                                        if stmt.span != inner.span {
                                            spans.push(stmt.span);
                                        }
                                        (is_ovl, has_final, Some((&fun.name, spans)))
                                    } else {
                                        (is_ovl, has_final, None)
                                    }
                                }
                                _ => (false, false, None),
                            };
                            if let Some((name, spans)) = method_info {
                                if parent_finals.contains(name) {
                                    if is_overload {
                                        if class_uses_override_decorators && !reported_class_level_final_override {
                                            reported_class_level_final_override = true;
                                            self.errors.push(TypeError::other(
                                                format!("cannot override final method '{}' from '{}'", name, parent),
                                                class.span,
                                            ));
                                        }
                                        if !seen_first_overload.contains(name.as_str()) {
                                            seen_first_overload.insert(name.clone());
                                            for sp in spans {
                                                self.errors.push(TypeError::other(
                                                    format!("cannot override final method '{}' from '{}'", name, parent),
                                                    sp,
                                                ));
                                            }
                                        } else if overload_has_final {
                                            self.errors.push(TypeError::other(
                                                format!("cannot override final method '{}' from '{}'", name, parent),
                                                stmt.span,
                                            ));
                                        }
                                    } else {
                                        for sp in &spans {
                                            self.errors.push(TypeError::other(
                                                format!("cannot override final method '{}' from '{}'", name, parent),
                                                *sp,
                                            ));
                                        }
                                        let return_span = match &stmt.kind {
                                            StmtKind::FunDef(fun) => fun.return_type.as_ref().map(|annot| annot.span),
                                            StmtKind::Decorated { inner, .. } => {
                                                if let StmtKind::FunDef(fun) = &inner.kind {
                                                    fun.return_type.as_ref().map(|annot| annot.span)
                                                } else {
                                                    None
                                                }
                                            }
                                            _ => None,
                                        };
                                        if let Some(sp) = return_span {
                                            self.errors.push(TypeError::other(
                                                format!("cannot override final method '{}' from '{}'", name, parent),
                                                sp,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let typedef_fields = if let Some(class_info) = self.class_infos.get(&class.name) {
                    class_info.field_order.iter()
                        .filter_map(|fname| class_info.fields.get(fname).map(|minfo| FieldDef {
                            name: fname.clone(),
                            ty: minfo.ty.clone(),
                            has_default: if class_info.is_typeddict { !minfo.is_required } else { minfo.has_default },
                        }))
                        .collect()
                } else {
                    fields.clone()
                };
                let typedef_type_params = self
                    .class_infos
                    .get(&class.name)
                    .map(|info| info.type_params.iter().map(|tp| tp.name.clone()).collect())
                    .unwrap_or_else(|| class.type_params.clone());
                self.type_defs.insert(class.name.clone(), TypeDef {
                    name: class.name.clone(),
                    type_params: typedef_type_params,
                    fields: typedef_fields,
                    base_type: None,
                });

                {
                    let inferred_type_params = self
                        .class_infos
                        .get(&class.name)
                        .map(|info| info.type_params.clone())
                        .unwrap_or_default();
                    let has_variadic = inferred_type_params
                        .iter()
                        .any(|tp| matches!(tp.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec));
                    let param_count = if !inferred_type_params.is_empty() && !has_variadic {
                        Some(inferred_type_params.len())
                    } else {
                        let mut count = None;
                        for base in &class.bases {
                            if let ExprKind::Index { obj, index } = &base.kind {
                                if let ExprKind::Ident(name) = &obj.kind {
                                    if name == "Generic" {
                                        let is_variadic_or_paramspec = |e: &Expr| {
                                            matches!(&e.kind, ExprKind::Starred(_))
                                                || matches!(&e.kind, ExprKind::Ident(n)
                                                    if self.type_vars.get(n).map_or(false,
                                                        |&(_, k)| matches!(k, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec)))
                                        };
                                        let variadic = match &index.kind {
                                            ExprKind::Tuple(elts) => elts.iter().any(is_variadic_or_paramspec),
                                            _ => is_variadic_or_paramspec(index),
                                        };
                                        if !variadic {
                                            count = Some(match &index.kind {
                                                ExprKind::Tuple(elts) => elts.len(),
                                                _ => 1,
                                            });
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                        count
                    };
                    if let Some(n) = param_count {
                        self.generic_param_count.insert(class.name.clone(), n);
                    }
                }

                {
                    let variances = self.extract_class_type_param_variances(class);
                    if !variances.is_empty() {
                        self.class_type_param_variance.insert(class.name.clone(), variances);
                    }
                }

                self.check_variance_in_inheritance(class);
                self.check_protocol_variance_declarations(class);
                self.check_protocol_method_bodies(class);
                self.check_deprecated_protocol_overrides(class);

                self.bind_class_symbol(&class.name);

                let saved_in_class_body = self.in_class_body;
                let saved_class_name = self.current_class_name.take();
                self.in_class_body = true;
                self.current_class_name = Some(class.name.clone());

                self.env.push_scope();
                self.push_annotation_runtime_scope();
                self.bind_annotation_runtime_name(class.name.clone(), true);
                self.class_generic_name_scopes.push(local_class_generic_names.clone());
                self.forbidden_generic_name_scopes.push(outer_forbidden_generic_names.clone());
                for stmt in &class.body {
                    match &stmt.kind {
                        StmtKind::Assign { type_annot: Some(annot), .. } => {
                            self.validate_runtime_annotation_visibility(annot);
                            self.validate_typevar_scope_in_annot(
                                annot,
                                &local_class_generic_names,
                                &outer_forbidden_generic_names,
                            );
                        }
                        StmtKind::Decorated { inner, .. } => {
                            if let StmtKind::Assign { type_annot: Some(annot), .. } = &inner.kind {
                                self.validate_runtime_annotation_visibility(annot);
                                self.validate_typevar_scope_in_annot(
                                    annot,
                                    &local_class_generic_names,
                                    &outer_forbidden_generic_names,
                                );
                            }
                        }
                        _ => {}
                    }
                    match &stmt.kind {
                        StmtKind::FunDef(fun) => {
                            if !outer_forbidden_generic_names.is_empty() {
                                let mut allowed_method_typevars = self.module_type_var_names.clone();
                                allowed_method_typevars.extend(local_class_generic_names.iter().cloned());
                                for forbidden in &outer_forbidden_generic_names {
                                    allowed_method_typevars.remove(forbidden);
                                }
                                for param in &fun.params {
                                    if let Some(annot) = &param.type_annot {
                                        self.validate_typevar_scope_in_annot(
                                            annot,
                                            &allowed_method_typevars,
                                            &outer_forbidden_generic_names,
                                        );
                                    }
                                }
                                if let Some(rt) = &fun.return_type {
                                    self.validate_typevar_scope_in_annot(
                                        rt,
                                        &allowed_method_typevars,
                                        &outer_forbidden_generic_names,
                                    );
                                }
                            }
                            if let Err(e) = self.check_fundef(fun) {
                                self.errors.push(e);
                            }
                        }
                        StmtKind::Decorated { inner, decorators } => {
                            for d in decorators {
                                let _ = self.infer_expr(d);
                            }
                            if let Err(e) = self.check_stmt(inner) {
                                self.errors.push(e);
                            }
                        }
                        StmtKind::ClassDef(nested) => {
                            if let Err(e) = self.check_classdef(nested) {
                                self.errors.push(e);
                            }
                        }
                        StmtKind::Assign { type_annot: Some(annot), target, value } => {
                            let is_type_statement = Self::type_statement_params_from_annot(annot).is_some();
                            let is_type_alias = matches!(&annot.kind, TypeAnnotKind::Named(n)
                                if n == "TypeAlias" || self.type_alias_names.contains(n.as_str()))
                                || is_type_statement;
                            if is_type_alias {
                                if let Err(e) = self.check_assign(target, Some(annot), value, stmt.span) {
                                    self.errors.push(e);
                                }
                            } else {
                                self.check_class_body_annotated_initializer(target, annot, value, stmt.span);
                            }
                        }
                        StmtKind::Assign { type_annot: None, target, value } => {
                            let is_typevar_family = matches!(
                                &value.kind,
                                ExprKind::Call { func, .. }
                                    if matches!(&func.kind, ExprKind::Ident(name)
                                        if matches!(name.as_str(), "TypeVar" | "ParamSpec" | "TypeVarTuple"))
                            );
                            if is_typevar_family {
                                if let Err(e) = self.check_assign(target, None, value, stmt.span) {
                                    self.errors.push(e);
                                }
                            }
                        }
                        _ => {}
                    }
                    self.register_annotation_runtime_stmt_name(stmt);
                }
                self.forbidden_generic_name_scopes.pop();
                self.class_generic_name_scopes.pop();
                self.pop_annotation_runtime_scope();
                self.env.pop_scope();

                self.in_class_body = saved_in_class_body;
                self.current_class_name = saved_class_name;
            }
            ClassKind::ValueObject(base_annot) => {
                let base_name = match &base_annot.kind {
                    TypeAnnotKind::Named(n) => vec![n.clone()],
                    _ => vec![],
                };
                self.hierarchy.add(&class.name, &base_name);

                let base_ty = self.resolve_type_annot(base_annot)?;
                self.type_defs.insert(class.name.clone(), TypeDef {
                    name: class.name.clone(),
                    type_params: vec![],
                    fields: vec![FieldDef {
                        name: "value".to_string(),
                        ty: base_ty.clone(),
                        has_default: false,
                    }],
                    base_type: Some(base_ty.clone()),
                });

                self.bind_class_symbol(&class.name);
            }
        }
        if matches!(class.kind, ClassKind::Regular) {
            self.check_constructor_signature_consistency(class);
        }
        for id in class_type_var_ids {
            self.type_var_defs.remove(&id);
        }
        for (name, prev) in saved_class_type_vars.into_iter().rev() {
            if let Some(prev) = prev {
                self.type_vars.insert(name, prev);
            } else {
                self.type_vars.remove(&name);
            }
        }
        Ok(())
    }

    pub(super) fn check_typeddict_definition(&mut self, class: &ClassDef) {
        let explicit_closed = {
            let mut i = 0usize;
            let mut out = None;
            while i + 2 < class.bases.len() {
                if let ExprKind::Ident(name) = &class.bases[i].kind {
                    if name == "closed"
                        && matches!(&class.bases[i + 1].kind, ExprKind::Ident(eq) if eq == "=")
                    {
                        out = match &class.bases[i + 2].kind {
                            ExprKind::Bool(v) => Some(*v),
                            _ => out,
                        };
                    }
                }
                i += 1;
            }
            out
        };
        let explicit_extra_items_expr = {
            let mut i = 0usize;
            let mut out = None;
            while i + 2 < class.bases.len() {
                if let ExprKind::Ident(name) = &class.bases[i].kind {
                    if name == "extra_items"
                        && matches!(&class.bases[i + 1].kind, ExprKind::Ident(eq) if eq == "=")
                    {
                        out = Some(&class.bases[i + 2]);
                        break;
                    }
                }
                i += 1;
            }
            out
        };
        let mut i = 0usize;
        while i + 2 < class.bases.len() {
            if matches!(&class.bases[i].kind, ExprKind::Ident(name) if name == "metaclass")
                && matches!(&class.bases[i + 1].kind, ExprKind::Ident(eq) if eq == "=")
            {
                self.errors.push(TypeError::other(
                    "TypedDict cannot specify a metaclass",
                    class.span,
                ));
                i += 3;
                continue;
            }
            let ExprKind::Ident(name) = &class.bases[i].kind else {
                i += 1;
                continue;
            };
            if !matches!(name.as_str(), "total" | "closed" | "extra_items") {
                i += 1;
                continue;
            }
            if !matches!(&class.bases[i + 1].kind, ExprKind::Ident(eq) if eq == "=") {
                i += 1;
                continue;
            }
            if matches!(name.as_str(), "total" | "closed")
                && !matches!(class.bases[i + 2].kind, ExprKind::Bool(_))
            {
                self.errors.push(TypeError::other(
                    format!("Argument to \"{}\" must be a literal True or False", name),
                    class.bases[i + 2].span,
                ));
            }
            if name == "extra_items" && Self::typeddict_expr_contains_required_like(&class.bases[i + 2]) {
                self.errors.push(TypeError::other(
                    "'extra_items' value cannot be 'Required[...]' or 'NotRequired[...]'",
                    class.bases[i + 2].span,
                ));
            }
            i += 3;
        }

        let mut seen_kw = HashSet::new();
        let mut j = 0usize;
        while j + 2 < class.bases.len() {
            let ExprKind::Ident(name) = &class.bases[j].kind else {
                j += 1;
                continue;
            };
            if matches!(&class.bases[j + 1].kind, ExprKind::Ident(eq) if eq == "=") {
                if !matches!(name.as_str(), "metaclass" | "total" | "closed" | "extra_items")
                    && !seen_kw.contains(name)
                {
                    self.errors.push(TypeError::other(
                        format!("unexpected TypedDict keyword argument '{}'", name),
                        class.bases[j].span,
                    ));
                    seen_kw.insert(name.clone());
                }
                j += 3;
            } else {
                j += 1;
            }
        }

        for stmt in &class.body {
            match &stmt.kind {
                StmtKind::FunDef(_) => {
                    self.errors.push(TypeError::other("TypedDict methods are not allowed", stmt.span));
                }
                StmtKind::Decorated { decorators, inner } => {
                    if matches!(&inner.kind, StmtKind::FunDef(_)) {
                        for decorator in decorators {
                            self.errors.push(TypeError::other("TypedDict methods are not allowed", decorator.span));
                        }
                        self.errors.push(TypeError::other("TypedDict methods are not allowed", inner.span));
                    }
                }
                StmtKind::Assign { type_annot: Some(annot), .. } => {
                    if Self::annot_has_invalid_required_notrequired_nesting(annot) {
                        self.errors.push(TypeError::other(
                            "Required and NotRequired cannot be nested inside each other",
                            annot.span,
                        ));
                    }
                }
                _ => {}
            }
        }

        let Some(class_info) = self.class_infos.get(&class.name).cloned() else {
            return;
        };
        if !class_info.is_typeddict {
            for stmt in &class.body {
                if let StmtKind::Assign { type_annot: Some(annot), .. } = &stmt.kind
                    && Self::annot_contains_required_notrequired(annot)
                {
                    self.errors.push(TypeError::other(
                        "Required and NotRequired are only allowed in TypedDict item annotations",
                        annot.span,
                    ));
                }
            }
        }
        let direct_fields: Vec<(&String, &MemberInfo, Span)> = class.body.iter()
            .filter_map(|stmt| {
                let StmtKind::Assign { target, .. } = &stmt.kind else { return None; };
                let Pattern::Name(name, _) = target else { return None; };
                let field = class_info.fields.get(name)?;
                if field.defined_in == class.name {
                    Some((name, field, stmt.span))
                } else {
                    None
                }
            })
            .collect();

        let inherited_infos: Vec<_> = class_info.bases.iter()
            .filter_map(|base| self.class_infos.get(base).filter(|info| info.is_typeddict))
            .cloned()
            .collect();
        let typeddict_bases: Vec<String> = class_info
            .bases
            .iter()
            .filter(|base| self.class_infos.get(*base).is_some_and(|info| info.is_typeddict))
            .cloned()
            .collect();
        let inherited_closed = class_info
            .bases
            .iter()
            .any(|base| self.collect_typeddict_effective_closed(base) == Some(true));
        let inherited_explicit_extra = inherited_infos.iter().find_map(|info| {
            info.typeddict_extra_items.clone().map(|ty| (ty, info.typeddict_extra_items_readonly))
        });
        let has_direct_typeddict_base = class_info
            .bases
            .iter()
            .any(|base| base == "TypedDict" || self.class_infos.get(base).is_some_and(|info| info.is_typeddict));
        let has_direct_nontypeddict_base = class_info
            .bases
            .iter()
            .any(|base| base != "TypedDict"
                && base != "Generic"
                && self.class_infos.get(base).is_some_and(|info| !info.is_typeddict));
        if has_direct_typeddict_base && has_direct_nontypeddict_base {
            self.errors.push(TypeError::other(
                "TypedDict cannot inherit from both TypedDict and non-TypedDict bases",
                class.span,
            ));
        }

        let mut reported_mutable_type_change = false;
        for (field_name, field, field_span) in &direct_fields {
            for base in &typeddict_bases {
                let Some(base_fields) = self.collect_typeddict_fields(base) else {
                    continue;
                };
                let Some(base_field) = base_fields.get(field_name.as_str()) else {
                    continue;
                };
                if !self.typeddict_inherited_item_compatible(field, base_field) {
                    if !reported_mutable_type_change
                        && !base_field.is_readonly
                        && !field.is_readonly
                        && !Self::typeddict_type_equivalent(&field.ty, &base_field.ty)
                    {
                        self.errors.push(TypeError::other(
                            "TypedDict field type is incompatible with inherited definition",
                            class.span,
                        ));
                        reported_mutable_type_change = true;
                    }
                    self.errors.push(TypeError::other(
                        format!(
                            "field '{}' is incompatible with inherited TypedDict field",
                            field_name
                        ),
                        *field_span,
                    ));
                    break;
                }
            }
        }

        for i in 0..typeddict_bases.len() {
            for j in (i + 1)..typeddict_bases.len() {
                let Some(left_fields) = self.collect_typeddict_fields(&typeddict_bases[i]) else {
                    continue;
                };
                let Some(right_fields) = self.collect_typeddict_fields(&typeddict_bases[j]) else {
                    continue;
                };
                let mut reported = false;
                for (field_name, left_field) in &left_fields {
                    let Some(right_field) = right_fields.get(field_name) else {
                        continue;
                    };
                    if !self.typeddict_inherited_item_compatible(left_field, right_field)
                        || !self.typeddict_inherited_item_compatible(right_field, left_field)
                    {
                        self.errors.push(TypeError::other(
                            format!(
                                "TypedDict base classes define incompatible field '{}'",
                                field_name
                            ),
                            class.span,
                        ));
                        reported = true;
                        break;
                    }
                }
                if reported {
                    break;
                }
            }
        }

        if explicit_closed == Some(false) {
            if inherited_closed {
                self.errors.push(TypeError::other(
                    "Cannot set 'closed=False' when superclass is 'closed=True'",
                    class.span,
                ));
            } else if inherited_explicit_extra.is_some() {
                self.errors.push(TypeError::other(
                    "Cannot set 'closed=False' when superclass has 'extra_items'",
                    class.span,
                ));
            }
        }

        if explicit_closed == Some(true) {
            if let Some((_extra_ty, readonly)) = &inherited_explicit_extra {
                if !*readonly {
                    self.errors.push(TypeError::other(
                        "Cannot set 'closed=True' when superclass has non-read-only 'extra_items'",
                        class.span,
                    ));
                }
            }
        }

        if explicit_closed.is_none() && inherited_closed && !direct_fields.is_empty() {
            self.errors.push(TypeError::other(
                format!("'{}' is a closed TypedDict; extra keys not allowed", class.name),
                class.span,
            ));
            for (field_name, _, field_span) in &direct_fields {
                self.errors.push(TypeError::other(
                    format!("'{}' is a closed TypedDict; extra key '{}' not allowed", class.name, field_name),
                    *field_span,
                ));
            }
        }

        if let (Some((base_extra_ty, base_extra_readonly)), Some(extra_expr)) = (&inherited_explicit_extra, explicit_extra_items_expr) {
            if !base_extra_readonly {
                let current_extra_ty = self.expr_as_type(extra_expr).unwrap_or(Type::Unknown);
                if !Self::assert_type_equivalent(base_extra_ty, &current_extra_ty) {
                    self.errors.push(TypeError::other(
                        "Cannot change 'extra_items' type unless it is 'ReadOnly' in the superclass",
                        class.span,
                    ));
                }
            }
        }

        if let Some((base_extra_ty, base_extra_readonly)) = inherited_explicit_extra {
            for (field_name, field, field_span) in &direct_fields {
                let compatible = if base_extra_readonly {
                    assignable::is_assignable(&field.ty, &base_extra_ty, &self.subst, &self.hierarchy)
                } else {
                    Self::typeddict_type_equivalent(&field.ty, &base_extra_ty)
                };
                if !base_extra_readonly && field.is_required {
                    self.errors.push(TypeError::other(
                        format!("Required key '{}' is not known to '{}'", field_name, class_info.bases.first().cloned().unwrap_or_default()),
                        class.span,
                    ));
                    self.errors.push(TypeError::other(
                        format!("Required key '{}' is not known to inherited extra_items", field_name),
                        *field_span,
                    ));
                    continue;
                }
                if !compatible {
                    self.errors.push(TypeError::other(
                        format!("field '{}' is incompatible with inherited extra_items", field_name),
                        class.span,
                    ));
                    self.errors.push(TypeError::other(
                        format!("'{}' is not assignable to inherited extra_items", self.subst.display_type(&field.ty)),
                        *field_span,
                    ));
                }
            }
        }
    }

    pub(super) fn typeddict_expr_contains_required_like(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => matches!(name.as_str(), "Required" | "NotRequired"),
            ExprKind::Index { obj, index } => {
                matches!(&obj.kind, ExprKind::Ident(name) if matches!(name.as_str(), "Required" | "NotRequired"))
                    || Self::typeddict_expr_contains_required_like(obj)
                    || Self::typeddict_expr_contains_required_like(index)
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                items.iter().any(Self::typeddict_expr_contains_required_like)
            }
            ExprKind::Member { obj, .. } => Self::typeddict_expr_contains_required_like(obj),
            ExprKind::BinOp { left, right, .. } => {
                Self::typeddict_expr_contains_required_like(left)
                    || Self::typeddict_expr_contains_required_like(right)
            }
            _ => false,
        }
    }

    pub(super) fn check_invalid_init_self_annotation(&mut self, class: &ClassDef) {
        let class_type_params: HashSet<&str> = if let Some(class_info) = self.class_infos.get(&class.name) {
            class_info.type_params.iter().map(|tp| tp.name.as_str()).collect()
        } else {
            class.type_params
                .iter()
                .map(|tp| tp.trim_start_matches('*').trim_start_matches('*'))
                .collect()
        };
        if class_type_params.is_empty() {
            return;
        }
        for stmt in &class.body {
            let fun = match &stmt.kind {
                StmtKind::FunDef(fun) if fun.name == "__init__" => Some(fun),
                StmtKind::Decorated { inner, .. } => match &inner.kind {
                    StmtKind::FunDef(fun) if fun.name == "__init__" => Some(fun),
                    _ => None,
                },
                _ => None,
            };
            let Some(fun) = fun else { continue; };
            let Some(self_annot) = fun.params.first().and_then(|param| param.type_annot.as_ref()) else {
                continue;
            };
            if Self::annot_contains_named_type_param(self_annot, &class_type_params) {
                self.errors.push(TypeError::other(
                    "class-scoped type variables are not allowed in __init__ self annotation",
                    self_annot.span,
                ));
            }
        }
    }

    pub(super) fn bind_class_symbol(&mut self, name: &str) {
        let binding_ty = self.class_symbol_binding_type(name);
        self.env.bind(name.to_string(), binding_ty, false);
    }
}
