use super::*;

impl Checker {
    pub(super) fn is_typing_name(&self, name: &str, target: &str) -> bool {
        self.canonical_typing_name(name) == target || self.qualified_typing_name_suffix(name) == Some(target)
    }

    pub(super) fn collect_bound_paramspecs_from_annot(&self, annot: &TypeAnnot, out: &mut HashSet<String>) {
        match &annot.kind {
            TypeAnnotKind::Callable { params, syntax, .. } => {
                if let (Some(param), CallableSyntax::ParamSpec) = (params.first(), *syntax) {
                    self.collect_bound_paramspecs_from_callable_param(param, out);
                }
            }
            TypeAnnotKind::Subscript { name, args }
                if self.is_typing_name(name, "Callable") && !args.is_empty() =>
            {
                self.collect_bound_paramspecs_from_callable_param(&args[0], out);
            }
            TypeAnnotKind::Subscript { args, .. } => {
                for arg in args {
                    self.collect_bound_paramspecs_from_annot(arg, out);
                }
            }
            TypeAnnotKind::Union(items) => {
                for item in items {
                    self.collect_bound_paramspecs_from_annot(item, out);
                }
            }
            TypeAnnotKind::Optional(inner) => self.collect_bound_paramspecs_from_annot(inner, out),
            _ => {}
        }
    }

    pub(super) fn collect_bound_paramspecs_from_callable_param(&self, annot: &TypeAnnot, out: &mut HashSet<String>) {
        if let Some(name) = self.paramspec_name_from_annot(annot) {
            out.insert(name);
            return;
        }
        let TypeAnnotKind::Subscript { name, args } = &annot.kind else {
            return;
        };
        if !self.is_typing_name(name, "Concatenate") || args.is_empty() {
            return;
        }
        if let Some(name) = self.paramspec_name_from_annot(args.last().unwrap()) {
            out.insert(name);
        }
    }

    pub(super) fn validate_function_paramspec_annotations(&mut self, fun: &FunDef) {
        let current_scope = self.paramspec_scopes.last().cloned().unwrap_or_default();
        let mut seen_components: HashMap<String, (Option<(Span, usize)>, Option<(Span, usize)>)> =
            HashMap::new();
        for (idx, param) in fun.params.iter().enumerate() {
            let Some(annot) = &param.type_annot else {
                continue;
            };
            if let Some((name, is_args)) = self.paramspec_component_from_annot(annot) {
                if !current_scope.contains(&name) && self.current_class_name.is_none() {
                    self.errors.push(TypeError::other(
                        "ParamSpec components are not valid in this scope",
                        annot.span,
                    ));
                }
                match (param.kind, is_args) {
                    (uir::ParamKind::Args, true) => {
                        seen_components.entry(name).or_default().0 = Some((param.span, idx));
                    }
                    (uir::ParamKind::Kwargs, false) => {
                        seen_components.entry(name).or_default().1 = Some((param.span, idx));
                    }
                    _ => {
                        self.errors.push(TypeError::other(
                            "ParamSpec components must appear as *args: P.args and **kwargs: P.kwargs",
                            annot.span,
                        ));
                    }
                }
            } else {
                self.validate_paramspec_annotation_context(annot, true);
            }
        }
        if let Some(ret) = &fun.return_type {
            self.validate_paramspec_annotation_context(ret, true);
        }
        for (_name, (args_info, kwargs_info)) in seen_components {
            match (args_info, kwargs_info) {
                (Some((args_span, args_idx)), Some((kwargs_span, kwargs_idx))) => {
                    if kwargs_idx != args_idx + 1 {
                        self.errors.push(TypeError::other(
                            "P.args and P.kwargs must be adjacent in a function signature",
                            kwargs_span,
                        ));
                    } else {
                        let _ = args_span;
                    }
                }
                (Some((span, _)), None) | (None, Some((span, _))) => {
                    self.errors.push(TypeError::other(
                        "P.args and P.kwargs must be used together in a function signature",
                        span,
                    ));
                }
                (None, None) => {}
            }
        }
    }

    pub(super) fn validate_function_typevartuple_annotations(&mut self, fun: &FunDef) {
        for param in &fun.params {
            if let Some(annot) = &param.type_annot {
                self.validate_typevartuple_annotation_context(annot, false);
            }
        }
        if let Some(ret) = &fun.return_type {
            self.validate_typevartuple_annotation_context(ret, false);
        }
    }

    pub(super) fn validate_typevartuple_param_list(&mut self, params: &[String], span: Span) {
        let count = params
            .iter()
            .filter(|tp| tp.starts_with('*') && !tp.starts_with("**"))
            .count();
        if count > 1 {
            self.errors.push(TypeError::other(
                "only one TypeVarTuple may appear in a type parameter list",
                span,
            ));
        }
    }

    pub(super) fn extract_class_type_param_variances(&self, class: &ClassDef) -> Vec<Variance> {
        if !class.type_params.is_empty() {
            let mut out: Vec<Variance> = vec![Variance::Inferred; class.type_params.len()];
            if out.iter().any(|variance| matches!(variance, Variance::Inferred)) {
                let inferred = self.infer_class_variances_from_body(class);
                for (slot, inferred_var) in out.iter_mut().zip(inferred.iter()) {
                    if matches!(slot, Variance::Inferred) {
                        *slot = *inferred_var;
                    }
                }
            }
            return out;
        }
        if let Some(class_info) = self.class_infos.get(&class.name).filter(|info| !info.type_params.is_empty()) {
            let mut out: Vec<Variance> = class_info
                .type_params
                .iter()
                .map(|tp| {
                    self.type_vars
                        .get(tp.name.as_str())
                        .and_then(|(id, _)| self.type_var_defs.get(id))
                        .map(|def| def.variance)
                        .unwrap_or(tp.variance)
                })
                .collect();
            if out.iter().any(|variance| matches!(variance, Variance::Inferred)) {
                let inferred = self.infer_class_variances_from_body(class);
                for (slot, inferred_var) in out.iter_mut().zip(inferred.iter()) {
                    if matches!(slot, Variance::Inferred) {
                        *slot = *inferred_var;
                    }
                }
            }
            return out;
        }
        for base in &class.bases {
            let ExprKind::Index { obj, index } = &base.kind else { continue };
            let ExprKind::Ident(base_name) = &obj.kind else { continue };
            if base_name != "Generic" { continue; }
            let args: Vec<&Expr> = match &index.kind {
                ExprKind::Tuple(items) => items.iter().collect(),
                _ => vec![index],
            };
            let mut out: Vec<Variance> = args.iter().map(|arg| {
                if let ExprKind::Ident(name) = &arg.kind {
                    if let Some(&(id, _)) = self.type_vars.get(name.as_str()) {
                        if let Some(def) = self.type_var_defs.get(&id) {
                            return def.variance;
                        }
                    }
                }
                Variance::Inferred
            }).collect();
            if out.iter().any(|variance| matches!(variance, Variance::Inferred)) {
                let inferred = self.infer_class_variances_from_body(class);
                for (slot, inferred_var) in out.iter_mut().zip(inferred.iter()) {
                    if matches!(slot, Variance::Inferred) {
                        *slot = *inferred_var;
                    }
                }
            }
            return out;
        }
        vec![]
    }

    pub(super) fn effective_variance_of_type_arg(
        &self,
        expr: &Expr,
        local_param_variances: Option<&HashMap<String, Variance>>,
    ) -> Option<Variance> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if let Some(local) = local_param_variances {
                    if let Some(variance) = local.get(name) {
                        return Some(*variance);
                    }
                }
                if let Some(&(id, _)) = self.type_vars.get(name.as_str()) {
                    if let Some(def) = self.type_var_defs.get(&id) {
                        return Some(def.variance);
                    }
                }
                None
            }
            ExprKind::Index { obj, index } => {
                let ExprKind::Ident(wrapper_name) = &obj.kind else { return None };
                let wrapper_variances = self.class_type_param_variance.get(wrapper_name.as_str())?;
                let args: Vec<&Expr> = match &index.kind {
                    ExprKind::Tuple(items) => items.iter().collect(),
                    _ => vec![index],
                };
                if wrapper_variances.len() == 1 && args.len() == 1 {
                    let inner_var = self.effective_variance_of_type_arg(args[0], local_param_variances)?;
                    Some(Self::compose_variance(wrapper_variances[0], inner_var))
                } else if wrapper_variances.len() == args.len() {
                    let mut result: Option<Variance> = None;
                    for (wv, arg) in wrapper_variances.iter().zip(args.iter()) {
                        if let Some(inner_var) = self.effective_variance_of_type_arg(arg, local_param_variances) {
                            let composed = Self::compose_variance(*wv, inner_var);
                            result = Some(composed);
                        }
                    }
                    result
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub(super) fn effective_variance_of_type(
        &self,
        ty: &Type,
        local_param_variances: Option<&HashMap<String, Variance>>,
    ) -> Option<Variance> {
        match self.subst.resolve_type(ty) {
            Type::Var(id) => {
                let def = self.type_var_defs.values().find(|def| def.id == id)?;
                if let Some(local) = local_param_variances {
                    if let Some(variance) = local.get(&def.name) {
                        return Some(*variance);
                    }
                }
                Some(def.variance)
            }
            Type::Record { name, fields } => {
                let wrapper_variances = self.class_type_param_variance.get(name.as_str())?;
                let args = Self::record_specialization_args(&fields)?;
                if wrapper_variances.len() == 1 && args.len() == 1 {
                    let inner_var =
                        self.effective_variance_of_type(&args[0], local_param_variances)?;
                    Some(Self::compose_variance(wrapper_variances[0], inner_var))
                } else if wrapper_variances.len() == args.len() {
                    let mut result: Option<Variance> = None;
                    for (wv, arg) in wrapper_variances.iter().zip(args.iter()) {
                        if let Some(inner_var) =
                            self.effective_variance_of_type(arg, local_param_variances)
                        {
                            result = Some(Self::compose_variance(*wv, inner_var));
                        }
                    }
                    result
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub(super) fn compose_variance(outer: Variance, inner: Variance) -> Variance {
        match (outer, inner) {
            (Variance::Invariant, _) | (_, Variance::Invariant) => Variance::Invariant,
            (Variance::Inferred, x) | (x, Variance::Inferred) => x,
            (Variance::Covariant, Variance::Covariant) => Variance::Covariant,
            (Variance::Covariant, Variance::Contravariant) => Variance::Contravariant,
            (Variance::Contravariant, Variance::Covariant) => Variance::Contravariant,
            (Variance::Contravariant, Variance::Contravariant) => Variance::Covariant,
        }
    }

    pub(super) fn check_variance_in_inheritance(&mut self, class: &ClassDef) {
        let local_param_variances: HashMap<String, Variance> = self
            .class_type_param_variance
            .get(&class.name)
            .map(|variances| {
                class
                    .type_params
                    .iter()
                    .map(|tp| tp.trim_start_matches('*').trim_start_matches('*').to_string())
                    .zip(variances.iter().copied())
                    .collect()
            })
            .unwrap_or_default();
        for base in &class.bases {
            let Some(mut base_ty) = self.expr_as_type(base) else { continue };
            let mut visiting = Vec::new();
            base_ty = self.expand_alias_refs_for_check(&base_ty, 6, &mut visiting);
            let Type::Record { name: base_name, fields } = base_ty else { continue };
            if base_name == "Generic" || base_name == "Protocol" { continue; }
            let base_variances = match self.class_type_param_variance.get(base_name.as_str()) {
                Some(v) => v.clone(),
                None => continue,
            };
            let args = Self::record_specialization_args(&fields).unwrap_or_default();
            for (i, arg) in args.iter().enumerate() {
                let Some(&expected_variance) = base_variances.get(i) else { continue };
                if expected_variance == Variance::Inferred { continue; }
                let Some(actual_variance) =
                    self.effective_variance_of_type(arg, Some(&local_param_variances))
                else { continue };
                if actual_variance == Variance::Inferred { continue; }
                if actual_variance == Variance::Invariant { continue; }
                let compatible = match expected_variance {
                    Variance::Invariant => false,
                    Variance::Covariant => actual_variance == Variance::Covariant,
                    Variance::Contravariant => actual_variance == Variance::Contravariant,
                    Variance::Inferred => true,
                };
                if !compatible {
                    let expected_str = match expected_variance {
                        Variance::Invariant => "invariant",
                        Variance::Covariant => "covariant",
                        Variance::Contravariant => "contravariant",
                        Variance::Inferred => "inferred",
                    };
                    let actual_str = match actual_variance {
                        Variance::Invariant => "invariant",
                        Variance::Covariant => "covariant",
                        Variance::Contravariant => "contravariant",
                        Variance::Inferred => "inferred",
                    };
                    let msg = format!(
                        "type argument {} is {} but '{}' expects {} type parameter",
                        i + 1, actual_str, base_name, expected_str
                    );
                    self.errors.push(TypeError::other(&msg, base.span));
                    if class.span != base.span {
                        self.errors.push(TypeError::other(&msg, class.span));
                    }
                }
            }
        }
    }

    pub(super) fn check_generic_protocol_args(&mut self, class: &ClassDef) {
        let has_protocol_shorthand = class.bases.iter().any(|base| {
            matches!(
                &base.kind,
                ExprKind::Index { obj, .. }
                    if matches!(&obj.kind, ExprKind::Ident(name) if name == "Protocol")
            )
        });
        let has_generic_base = class.bases.iter().any(|base| {
            matches!(
                &base.kind,
                ExprKind::Index { obj, .. }
                    if matches!(&obj.kind, ExprKind::Ident(name) if name == "Generic")
            )
        });
        if has_protocol_shorthand && has_generic_base && class.type_params.is_empty() {
            self.errors.push(TypeError::other(
                "cannot combine Protocol[...] shorthand with Generic[...] base",
                class.span,
            ));
        }
        for base in &class.bases {
            let ExprKind::Index { obj, index } = &base.kind else { continue };
            let ExprKind::Ident(base_name) = &obj.kind else { continue };
            if base_name != "Generic" && base_name != "Protocol" { continue; }
            let args: Vec<&Expr> = match &index.kind {
                ExprKind::Tuple(items) => items.iter().collect(),
                _ => vec![index],
            };
            let mut seen_names: Vec<String> = Vec::new();
            let mut seen_default = false;
            let mut seen_typevartuple = false;
            for arg in &args {
                let arg_name = match &arg.kind {
                    ExprKind::Ident(name) => Some(name.clone()),
                    ExprKind::Starred(inner) => {
                        if let ExprKind::Ident(name) = &inner.kind { Some(name.clone()) } else { None }
                    }
                    _ => None,
                };
                let is_typevar = arg_name.as_ref().is_some_and(|n| self.type_vars.contains_key(n.as_str()));
                if !is_typevar {
                    self.errors.push(TypeError::other(
                        format!("arguments to {}[] must be type variables", base_name),
                        arg.span,
                    ));
                } else if let Some(ref name) = arg_name {
                    if seen_names.contains(name) {
                        self.errors.push(TypeError::other(
                            format!("duplicate TypeVar '{}' in {}[]", name, base_name),
                            base.span,
                        ));
                    }
                    if let Some((id, kind)) = self.type_vars.get(name.as_str()).copied() {
                        let def = self.type_var_defs.get(&id);
                        let has_default = def.and_then(|d| d.default.as_ref()).is_some();
                        if let Some(default) = def.and_then(|d| d.default.as_ref()) {
                            let earlier_names: HashSet<&str> = seen_names.iter().map(String::as_str).collect();
                            let disallowed_ids: HashSet<TypeVarId> = self
                                .type_vars
                                .iter()
                                .filter(|(candidate, _)| candidate.as_str() != name.as_str())
                                .filter(|(candidate, _)| !earlier_names.contains(candidate.as_str()))
                                .map(|(_, (candidate_id, _))| *candidate_id)
                                .collect();
                            if Self::type_contains_type_var_ids(default, &disallowed_ids) {
                                self.errors.push(TypeError::other(
                                    "type parameter defaults may reference only earlier type parameters in Generic[...]",
                                    arg.span,
                                ));
                            }
                        }
                        if seen_default && !has_default {
                            self.errors.push(TypeError::other(
                                "non-default TypeVars cannot follow ones with defaults",
                                arg.span,
                            ));
                        }
                        if matches!(kind, TypeVarKind::TypeVarTuple) {
                            seen_typevartuple = true;
                        } else if seen_typevartuple && has_default && matches!(kind, TypeVarKind::TypeVar) {
                            self.errors.push(TypeError::other(
                                "a TypeVar following a TypeVarTuple cannot have a default",
                                arg.span,
                            ));
                        }
                        seen_default |= has_default;
                    }
                    seen_names.push(name.clone());
                }
            }
        }
        // Check: all TypeVars used in non-Generic/Protocol bases must appear
        // in the Generic[...] or Protocol[...] argument list.
        self.check_typevars_covered_by_generic(class);
    }

    fn check_typevars_covered_by_generic(&mut self, class: &ClassDef) {
        if !class.type_params.is_empty() { return; }
        let mut declared: HashSet<String> = HashSet::new();
        let mut has_explicit = false;
        for base in &class.bases {
            let ExprKind::Index { obj, index } = &base.kind else { continue };
            let ExprKind::Ident(name) = &obj.kind else { continue };
            if name != "Generic" && name != "Protocol" { continue; }
            has_explicit = true;
            let args: Vec<&Expr> = match &index.kind {
                ExprKind::Tuple(items) => items.iter().collect(),
                _ => vec![index],
            };
            for arg in args {
                match &arg.kind {
                    ExprKind::Ident(n) => { declared.insert(n.clone()); }
                    ExprKind::Starred(inner) => {
                        if let ExprKind::Ident(n) = &inner.kind { declared.insert(n.clone()); }
                    }
                    _ => {}
                }
            }
        }
        if !has_explicit { return; }
        for base in &class.bases {
            let ExprKind::Index { obj, index } = &base.kind else { continue };
            let ExprKind::Ident(name) = &obj.kind else { continue };
            if name == "Generic" || name == "Protocol" { continue; }
            let args: Vec<&Expr> = match &index.kind {
                ExprKind::Tuple(items) => items.iter().collect(),
                _ => vec![index],
            };
            for arg in args {
                let tv_name = match &arg.kind {
                    ExprKind::Ident(n) => Some(n.clone()),
                    ExprKind::Starred(inner) => {
                        if let ExprKind::Ident(n) = &inner.kind { Some(n.clone()) } else { None }
                    }
                    _ => None,
                };
                if let Some(ref n) = tv_name {
                    if self.type_vars.contains_key(n.as_str()) && !declared.contains(n) {
                        self.errors.push(TypeError::other(
                            format!("TypeVar '{}' used in base class but not in Generic/Protocol", n),
                            base.span,
                        ));
                    }
                }
            }
        }
    }

    pub(super) fn check_conflicting_generic_base_specializations(&mut self, class: &ClassDef) {
        let mut seen_specializations: HashMap<String, Type> = HashMap::new();
        for base in &class.bases {
            let Some(base_ty) = self.expr_as_type(base) else {
                continue;
            };
            for lineage_ty in self.specialized_record_lineage_types(&base_ty) {
                let Type::Record { name, fields } = self.subst.resolve_type(&lineage_ty) else {
                    continue;
                };
                if matches!(name.as_str(), "Generic" | "Protocol" | "object") {
                    continue;
                }
                if !fields.iter().any(|(field_name, _)| field_name == "__type_args__") {
                    continue;
                }
                if let Some(prev) = seen_specializations.get(&name) {
                    let Type::Record { fields: prev_fields, .. } = self.subst.resolve_type(prev) else {
                        continue;
                    };
                    if !Self::record_type_args_match(&prev_fields, &fields) {
                        let msg = format!(
                            "base classes define inconsistent specialization for '{}'",
                            name
                        );
                        self.errors.push(TypeError::other(&msg, base.span));
                        if class.span != base.span {
                            self.errors.push(TypeError::other(&msg, class.span));
                        }
                        break;
                    }
                } else {
                    seen_specializations.insert(name, lineage_ty);
                }
            }
        }
    }
}
