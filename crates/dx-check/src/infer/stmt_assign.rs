use super::*;

impl Checker {
    fn typevar_factory_name<'a>(&self, func: &'a Expr) -> Option<&'a str> {
        match &func.kind {
            ExprKind::Ident(name) => Some(name.as_str()),
            ExprKind::Member { field, .. }
                if matches!(field.as_str(), "TypeVar" | "ParamSpec" | "TypeVarTuple") => {
                Some(field.as_str())
            }
            _ => None,
        }
    }

    fn validate_alias_specialization_exprs(
        &mut self,
        alias_name: &str,
        params: &[TypeVarDef],
        args: &[&Expr],
        span: Span,
    ) {
        let min_required = params
            .iter()
            .filter(|param| {
                !matches!(param.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec)
                    && param.default.is_none()
            })
            .count();
        if args.len() < min_required {
            self.errors.push(TypeError::other(
                format!(
                    "too few type arguments for '{}' (expected at least {}, got {})",
                    alias_name, min_required, args.len()
                ),
                span,
            ));
            return;
        }

        let mut arg_index = 0usize;
        let mut saw_typevartuple = false;
        for (param_index, param_def) in params.iter().enumerate() {
            match param_def.kind {
                TypeVarKind::ParamSpec => {
                    if arg_index < args.len() {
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
                    arg_index = args.len().saturating_sub(trailing_required);
                }
                _ => {
                    let Some(arg_expr) = args.get(arg_index) else {
                        continue;
                    };
                    if matches!(arg_expr.kind, ExprKind::Starred(_)) && !saw_typevartuple {
                        self.errors.push(TypeError::other(
                            format!(
                                "cannot unpack TypeVarTuple into regular type parameter '{}' for '{}'",
                                param_def.name, alias_name
                            ),
                            arg_expr.span,
                        ));
                        return;
                    }
                    arg_index += 1;
                }
            }
        }
    }

    fn validate_type_alias_expr_variadics(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Index { obj, index } => {
                self.validate_type_alias_expr_variadics(obj);
                self.validate_type_alias_expr_variadics(index);
                let ExprKind::Ident(name) = &obj.kind else {
                    return;
                };
                let args: Vec<&Expr> = match &index.kind {
                    ExprKind::Tuple(items) => items.iter().collect(),
                    _ => vec![index.as_ref()],
                };
                if self.canonical_typing_name(name) == "tuple" {
                    let unpack_count = args
                        .iter()
                        .filter(|arg| matches!(arg.kind, ExprKind::Starred(_)))
                        .count();
                    if unpack_count > 1 {
                        self.errors.push(TypeError::other(
                            "tuple type may contain at most one unbounded unpack",
                            expr.span,
                        ));
                    }
                }
                if let Some(params) = self.alias_type_params.get(name.as_str()).cloned() {
                    self.validate_alias_specialization_exprs(name, &params, &args, expr.span);
                }
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Set(items) => {
                for item in items {
                    self.validate_type_alias_expr_variadics(item);
                }
            }
            ExprKind::Dict(items) => {
                for (key, value) in items {
                    self.validate_type_alias_expr_variadics(key);
                    self.validate_type_alias_expr_variadics(value);
                }
            }
            ExprKind::BinOp { left, right, .. } => {
                self.validate_type_alias_expr_variadics(left);
                self.validate_type_alias_expr_variadics(right);
            }
            ExprKind::Member { obj, .. }
            | ExprKind::Starred(obj)
            | ExprKind::UnaryOp { operand: obj, .. } => self.validate_type_alias_expr_variadics(obj),
            ExprKind::Call { func, args, kwargs } => {
                self.validate_type_alias_expr_variadics(func);
                for arg in args {
                    self.validate_type_alias_expr_variadics(arg);
                }
                for (_, arg) in kwargs {
                    self.validate_type_alias_expr_variadics(arg);
                }
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                self.validate_type_alias_expr_variadics(cond);
                self.validate_type_alias_expr_variadics(then_expr);
                self.validate_type_alias_expr_variadics(else_expr);
            }
            _ => {}
        }
    }

    fn annot_spells_invariant_container(&self, annot: &TypeAnnot) -> bool {
        let name = match &annot.kind {
            TypeAnnotKind::Named(name) | TypeAnnotKind::Subscript { name, .. } => name.as_str(),
            _ => return false,
        };
        matches!(
            self.canonical_typing_name(name),
            "list" | "dict" | "set" | "frozenset"
        )
    }

    fn protocol_target_type_from_annot_preserving_object(
        &mut self,
        annot: &TypeAnnot,
        resolved_ty: &Type,
    ) -> Type {
        let TypeAnnotKind::Subscript { name, args } = &annot.kind else {
            return resolved_ty.clone();
        };
        let Some(class_info) = self.class_infos.get(name).cloned() else {
            return resolved_ty.clone();
        };
        if !class_info.is_protocol
            || args.is_empty()
            || class_info.type_params.len() != args.len()
            || !class_info
                .type_params
                .iter()
                .all(|tp| matches!(tp.kind, TypeVarKind::TypeVar))
        {
            return resolved_ty.clone();
        }
        let Ok(mut type_args) = self.resolve_class_specialization_args(&class_info, args) else {
            return resolved_ty.clone();
        };
        let mut changed = false;
        for (arg_annot, type_arg) in args.iter().zip(type_args.iter_mut()) {
            if matches!(&arg_annot.kind, TypeAnnotKind::Named(name) if name == "object") {
                *type_arg = Type::Record { name: "object".to_string(), fields: vec![] };
                changed = true;
            }
        }
        if !changed {
            return resolved_ty.clone();
        }
        self.specialized_nominal_record_type(name, type_args)
            .unwrap_or_else(|| resolved_ty.clone())
    }

    pub(super) fn check_assign(
        &mut self,
        target: &Pattern,
        type_annot: Option<&TypeAnnot>,
        value: &Expr,
        span: Span,
    ) -> Result<(), TypeError> {
        self.check_typeddict_assignment_definition(target, value);
        self.check_newtype_assignment_definition(target, value);
        if self.register_typealiastype_assignment(target, value) {
            self.bind_pattern(target, &Type::Unknown, false);
            return Ok(());
        }
        if let Some(annot) = type_annot {
            self.validate_runtime_annotation_visibility(annot);
            let allowed = self.current_annotation_allowed_generic_names();
            let forbidden = self.current_forbidden_generic_names();
            self.validate_typevar_scope_in_annot(annot, &allowed, &forbidden);
            self.validate_self_usage_in_annot(annot, self.current_class_name.is_some());
            let in_typeddict_body = self.in_class_body
                && self
                    .current_class_name
                    .as_ref()
                    .and_then(|name| self.class_infos.get(name))
                    .is_some_and(|info| info.is_typeddict);
            if !in_typeddict_body && Self::annot_contains_required_notrequired(annot) {
                self.errors.push(TypeError::other(
                    "Required and NotRequired are only allowed in TypedDict item annotations",
                    annot.span,
                ));
            }
        }

        if let Pattern::Name(name, _) = target
            && let ExprKind::Call { func, .. } = &value.kind
            && matches!(&func.kind, ExprKind::Ident(callee) if matches!(callee.as_str(), "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag"))
        {
            self.unsupported_enum_factory_names.insert(name.clone());
            self.errors.push(TypeError::other(
                "Enum function syntax is not supported",
                span,
            ));
        }

        if let ExprKind::Call { func, args, kwargs } = &value.kind
            && let ExprKind::Ident(callee) = &func.kind
            && matches!(callee.as_str(), "TypeVar" | "ParamSpec" | "TypeVarTuple")
        {
            if let Some((_, bound_expr)) = kwargs.iter().find(|(kw_name, _)| kw_name == "bound")
                && self.expr_contains_typevar(bound_expr)
            {
                self.errors.push(TypeError::other("generic type not allowed", bound_expr.span));
            }
            if callee == "TypeVar" {
                for constraint_expr in args.iter().skip(1) {
                    if self.expr_contains_typevar(constraint_expr) {
                        self.errors.push(TypeError::other(
                            "generic type not allowed",
                            constraint_expr.span,
                        ));
                    }
                }
            }
        }

        // Annotation-only declaration: `x: Type` (parser emits None with same span as target)
        if let Some(annot) = type_annot {
            if self.paramspec_component_from_annot(annot).is_some() {
                self.errors.push(TypeError::other(
                    "ParamSpec components are only valid for *args and **kwargs parameters",
                    annot.span,
                ));
            }
            if matches!(value.kind, ExprKind::None) && value.span == span {
                // Feature 2b: Final without initialization
                let in_dataclass_body = self
                    .current_class_name
                    .as_ref()
                    .and_then(|name| self.class_infos.get(name))
                    .is_some_and(|info| info.is_dataclass);
                if Self::annot_contains_final(annot) && !in_dataclass_body {
                    self.errors.push(TypeError::other(
                        "Final variable must be initialized at declaration",
                        span,
                    ));
                }
                if let Pattern::Name(name, _) = target {
                    self.final_string_literals.remove(name);
                }
                // Feature 2d: Final[ClassVar] nesting — disabled: too many FPs
                // if Self::annot_has_final_classvar_nesting(annot) { ... }
                // Feature 4: ClassVar outside class body
                if Self::annot_contains_classvar(annot) && !self.in_class_body {
                    self.errors.push(TypeError::other(
                        "ClassVar is only allowed in class body annotations",
                        span,
                    ));
                }
                if self.in_class_body && matches!(&annot.kind, TypeAnnotKind::Named(name) if self.classvar_names.contains(name)) {
                    self.errors.push(TypeError::other(
                        "ClassVar without assigned value is not allowed",
                        span,
                    ));
                }
                let annot_ty = self.resolve_type_annot_reporting(annot);
                self.bind_pattern_annotated(target, &annot_ty, true);
                return Ok(());
            }
        }

        // ── TypeAlias validation ──
        if let Some(annot) = type_annot {
            let is_type_statement = Self::type_statement_params_from_annot(annot).is_some();
            let is_type_alias = matches!(&annot.kind, TypeAnnotKind::Named(n)
                if n == "TypeAlias" || self.type_alias_names.contains(n.as_str()))
                || is_type_statement;
            if is_type_alias {
                let mut invalid = false;
                let type_stmt_params = Self::type_statement_params_from_annot(annot).unwrap_or_default();
                let type_stmt_param_names: HashSet<String> = type_stmt_params.iter().map(|param| param.name.clone()).collect();
                let mut allowed_alias_typevars = if self.in_class_body {
                    HashSet::new()
                } else {
                    let mut names = self.current_annotation_allowed_generic_names();
                    names.extend(self.module_type_var_names.iter().cloned());
                    names
                };
                let mut forbidden_alias_typevars = self.current_forbidden_generic_names();
                if self.in_class_body {
                    forbidden_alias_typevars.extend(self.current_class_generic_names());
                }
                for forbidden in &forbidden_alias_typevars {
                    allowed_alias_typevars.remove(forbidden);
                }
                self.validate_self_usage_in_expr_type_context(value, self.current_class_name.is_some());
                self.validate_type_alias_expr_variadics(value);
                let resolved_alias_value = {
                    use crate::declare::resolve_type_expr as decl_resolve_type_expr;
                    let fallback_type_vars: HashMap<String, TypeVarDef> = self
                        .type_var_defs
                        .values()
                        .cloned()
                        .map(|def| (def.name.clone(), def))
                        .collect();
                    decl_resolve_type_expr(value, &fallback_type_vars)
                };
                self.validate_typevar_scope_in_expr_type_context(
                    value,
                    &allowed_alias_typevars,
                    &forbidden_alias_typevars,
                );
                if is_type_statement {
                    if self.function_depth > 0 {
                        self.errors.push(TypeError::other(
                            "type alias declaration is not allowed in function scope",
                            span,
                        ));
                        invalid = true;
                    }
                    if let Pattern::Name(name, _) = target {
                        if self.checked_type_alias_defs.contains(name) {
                            if let Some(first_span) = self.checked_type_alias_first_spans.get(name).copied() {
                                self.errors.push(TypeError::other(
                                    format!("type alias '{}' is redeclared", name),
                                    first_span,
                                ));
                            }
                            self.errors.push(TypeError::other(
                                format!("type alias '{}' is redeclared", name),
                                span,
                            ));
                            invalid = true;
                        }
                    }
                    let mut used_type_vars = HashSet::new();
                    self.collect_typevar_names_in_expr(value, &mut used_type_vars);
                    for used in used_type_vars {
                        if !type_stmt_param_names.contains(&used) {
                            self.errors.push(TypeError::other(
                                format!("type parameter '{}' is not in scope for this type alias", used),
                                value.span,
                            ));
                            invalid = true;
                        }
                    }
                    if let Pattern::Name(name, _) = target {
                        if self.typealiastype_expr_has_invalid_recursive_ref(value, name) {
                            self.errors.push(TypeError::other(
                                "circular dependency in type alias",
                                value.span,
                            ));
                            invalid = true;
                        } else if let ExprKind::Ident(other_alias) = &value.kind {
                            if let Some(other_ty) = self.type_alias_types.get(other_alias.as_str()) {
                                if Self::type_contains_alias_name(other_ty, name) {
                                    self.errors.push(TypeError::other(
                                        "circular dependency in type alias",
                                        value.span,
                                    ));
                                    invalid = true;
                                }
                            }
                        }
                    }
                }
                if let Pattern::Name(name, _) = target {
                    if self.type_alias_expr_has_unprotected_self_ref(value, name) {
                        self.errors.push(TypeError::other(
                            "circular dependency in type alias",
                            value.span,
                        ));
                        invalid = true;
                    } else if let Some(alias_ty) = resolved_alias_value.as_ref() {
                        let mut ref_names = HashSet::new();
                        self.collect_alias_ref_names_in_type(alias_ty, &mut ref_names);
                        for ref_name in ref_names {
                            if ref_name == *name {
                                continue;
                            }
                            if let Some(other_ty) = self.type_alias_types.get(ref_name.as_str()) {
                                if Self::type_contains_alias_name(other_ty, name) {
                                    self.errors.push(TypeError::other(
                                        "circular dependency in type alias",
                                        value.span,
                                    ));
                                    invalid = true;
                                    break;
                                }
                            }
                        }
                    }
                }
                if !self.is_valid_type_alias_expr_in_scope(value) {
                    self.errors.push(TypeError::other(
                        "invalid type alias expression",
                        value.span,
                    ));
                    invalid = true;
                } else if matches!(&value.kind, ExprKind::Index { obj, .. } if matches!(&obj.kind, ExprKind::Ident(n) if n == "ClassVar")) {
                    self.errors.push(TypeError::other(
                        "ClassVar is only allowed in class body annotations",
                        value.span,
                    ));
                    invalid = true;
                } else if let ExprKind::Ident(name) = &value.kind {
                    if self.type_vars.get(name.as_str()).is_some_and(|(_, kind)| matches!(kind, TypeVarKind::ParamSpec)) {
                        self.errors.push(TypeError::other(
                            "ParamSpec is not a valid type alias value",
                            value.span,
                        ));
                        invalid = true;
                    }
                }
                if let Pattern::Name(name, _) = target {
                    if matches!(&value.kind, ExprKind::Index { obj, .. } if matches!(&obj.kind, ExprKind::Ident(n) if n == "Annotated")) {
                        self.annotated_alias_names.insert(name.clone());
                    }
                    if invalid {
                        self.invalid_type_aliases.insert(name.clone());
                    }
                }
                let runtime_forbidden_alias = is_type_statement
                    || resolved_alias_value
                        .as_ref()
                        .is_some_and(|ty| matches!(ty, Type::TypeType(_)));
                if let Pattern::Name(name, _) = target {
                    if runtime_forbidden_alias {
                        self.type_alias_defs.insert(name.clone());
                    }
                    if is_type_statement {
                        self.checked_type_alias_defs.insert(name.clone());
                        self.checked_type_alias_first_spans.entry(name.clone()).or_insert(span);
                    }
                }
                let alias_runtime_ty = if is_type_statement {
                    Type::Unknown
                } else {
                    resolved_alias_value.clone().unwrap_or(Type::Unknown)
                };
                self.bind_pattern(target, &alias_runtime_ty, false);
                return Ok(());
            }
        }

        // ── TypeVar registration ──
        // Detect `T = TypeVar('T')` or `T = TypeVar('T', bound=X)` or `T = ParamSpec('T')`
        if let Pattern::Name(name, _) = target {
            if let ExprKind::Call { func, args, kwargs } = &value.kind {
                if let Some(fn_name) = self.typevar_factory_name(func) {
                    if matches!(fn_name, "TypeVar" | "ParamSpec" | "TypeVarTuple") {
                        if let Some(Expr { kind: ExprKind::Str(spec_name), span, .. }) = args.first() {
                            if spec_name != name {
                                self.errors.push(TypeError::other(
                                    format!("{} name '{}' does not match target '{}'", fn_name, spec_name, name),
                                    *span,
                                ));
                            }
                        }
                        let kind = match fn_name {
                            "ParamSpec" => TypeVarKind::ParamSpec,
                            "TypeVarTuple" => TypeVarKind::TypeVarTuple,
                            _ => TypeVarKind::TypeVar,
                        };
                        if kind == TypeVarKind::TypeVarTuple
                            && (args.len() > 1
                                || kwargs.iter().any(|(kw, _)| kw != "default"))
                        {
                            self.errors.push(TypeError::other(
                                "TypeVarTuple does not support variance, bounds, or constraints",
                                value.span,
                            ));
                        }
                        // Single constraint is disallowed: TypeVar("T", str) needs >= 2 constraints
                        if fn_name == "TypeVar" && args.len() == 2 {
                            self.errors.push(TypeError::other(
                                "TypeVar cannot have a single constraint; use 'bound' or provide at least two constraints",
                                value.span,
                            ));
                        }
                        // Parse variance kwargs: covariant=True / contravariant=True
                        let mut is_covariant = false;
                        let mut is_contravariant = false;
                        let mut infer_variance = false;
                        for (kw, kw_expr) in kwargs.iter() {
                            if kw == "covariant" {
                                if matches!(kw_expr.kind, ExprKind::Bool(true)) {
                                    is_covariant = true;
                                }
                            } else if kw == "contravariant" {
                                if matches!(kw_expr.kind, ExprKind::Bool(true)) {
                                    is_contravariant = true;
                                }
                            } else if kw == "infer_variance" {
                                if matches!(kw_expr.kind, ExprKind::Bool(true)) {
                                    infer_variance = true;
                                }
                            }
                        }
                        if is_covariant && is_contravariant {
                            self.errors.push(TypeError::other(
                                "TypeVar cannot be both covariant and contravariant",
                                value.span,
                            ));
                        }
                        if infer_variance && (is_covariant || is_contravariant) {
                            self.errors.push(TypeError::other(
                                "infer_variance cannot be combined with explicit variance",
                                value.span,
                            ));
                        }
                        let variance = if infer_variance {
                            Variance::Inferred
                        } else if is_covariant && !is_contravariant {
                            Variance::Covariant
                        } else if is_contravariant && !is_covariant {
                            Variance::Contravariant
                        } else {
                            Variance::Invariant // default: invariant (or both — error reported)
                        };
                        let fallback_type_vars: HashMap<String, TypeVarDef> = self
                            .type_var_defs
                            .values()
                            .cloned()
                            .map(|def| (def.name.clone(), def))
                            .collect();
                        let upper_bound = kwargs.iter()
                            .find(|(kw, _)| kw == "bound")
                            .and_then(|(_, expr)| crate::declare::resolve_type_expr(expr, &fallback_type_vars));
                        if let Some((_, bound_expr)) = kwargs.iter().find(|(kw, _)| kw == "bound") {
                            fn expr_uses_names(expr: &Expr, names: &HashSet<String>) -> bool {
                                match &expr.kind {
                                    ExprKind::Ident(name) => names.contains(name),
                                    ExprKind::Index { obj, index } => {
                                        expr_uses_names(obj, names) || expr_uses_names(index, names)
                                    }
                                    ExprKind::Tuple(items)
                                    | ExprKind::List(items)
                                    | ExprKind::Set(items) => {
                                        items.iter().any(|item| expr_uses_names(item, names))
                                    }
                                    ExprKind::Dict(items) => items.iter().any(|(key, value)| {
                                        expr_uses_names(key, names) || expr_uses_names(value, names)
                                    }),
                                    ExprKind::BinOp { left, right, .. } => {
                                        expr_uses_names(left, names) || expr_uses_names(right, names)
                                    }
                                    ExprKind::Member { obj, .. }
                                    | ExprKind::Starred(obj)
                                    | ExprKind::UnaryOp { operand: obj, .. } => {
                                        expr_uses_names(obj, names)
                                    }
                                    ExprKind::Call { func, args, kwargs } => {
                                        expr_uses_names(func, names)
                                            || args.iter().any(|arg| expr_uses_names(arg, names))
                                            || kwargs.iter().any(|(_, arg)| expr_uses_names(arg, names))
                                    }
                                    ExprKind::IfExpr { cond, then_expr, else_expr } => {
                                        expr_uses_names(cond, names)
                                            || expr_uses_names(then_expr, names)
                                            || expr_uses_names(else_expr, names)
                                    }
                                    ExprKind::FString(parts) => parts.iter().any(|part| match part {
                                        FStringPart::Expr(expr)
                                        | FStringPart::ExprWithSpec(expr, _) => {
                                            expr_uses_names(expr, names)
                                        }
                                        FStringPart::Literal(_) => false,
                                    }),
                                    _ => false,
                                }
                            }
                            let mut scoped_generic_names = self.current_class_generic_names();
                            scoped_generic_names.extend(self.current_function_generic_names());
                            if self.expr_contains_typevar(bound_expr)
                                || expr_uses_names(bound_expr, &scoped_generic_names)
                            {
                                self.errors.push(TypeError::other(
                                    "TypeVar bound cannot be generic",
                                    bound_expr.span,
                                ));
                            }
                            let bound_is_base_typeddict = matches!(&bound_expr.kind, ExprKind::Ident(bound_name) if bound_name == "TypedDict")
                                || upper_bound.as_ref().is_some_and(|bound_ty| {
                                    matches!(
                                        self.subst.resolve_type(bound_ty),
                                        Type::Record { ref name, .. } if name == "TypedDict"
                                    )
                                });
                            if bound_is_base_typeddict {
                                self.errors.push(TypeError::other(
                                    "TypedDict is not allowed as a TypeVar bound",
                                    bound_expr.span,
                                ));
                            }
                        }
                        let constraints = if fn_name == "TypeVar" {
                            args.iter()
                                .skip(1)
                                .filter_map(|expr| crate::declare::resolve_type_expr(expr, &fallback_type_vars))
                                .collect::<Vec<_>>()
                        } else {
                            vec![]
                        };
                        if upper_bound.is_some() && !constraints.is_empty() {
                            self.errors.push(TypeError::other(
                                "TypeVar cannot have both constraints and a bound",
                                value.span,
                            ));
                        }
                        let default = kwargs.iter()
                            .find(|(kw, _)| kw == "default")
                            .and_then(|(_, expr)| self.resolve_typevar_default_expr(expr));

                        let tv_id = if let Some(&(existing_id, _)) = self.type_vars.get(name) {
                            // Update variance on existing def
                            if let Some(def) = self.type_var_defs.get_mut(&existing_id) {
                                def.variance = variance;
                                def.upper_bound = upper_bound.clone().map(Box::new);
                                def.constraints = constraints.clone();
                                def.default = default.clone().map(Box::new);
                            }
                            existing_id
                        } else {
                            let fresh_id = self.fresh.fresh_type_var();
                            self.type_vars.insert(name.clone(), (fresh_id, kind));
                            self.type_var_defs.entry(fresh_id).or_insert(TypeVarDef {
                                id: fresh_id,
                                name: name.clone(),
                                kind,
                                upper_bound: upper_bound.clone().map(Box::new),
                                constraints: constraints.clone(),
                                variance,
                                default: default.clone().map(Box::new),
                            });
                            // Freeze this TypeVar so it won't be bound during unification
                            self.subst.frozen.insert(fresh_id);
                            fresh_id
                        };
                        if let Some(default_ty) = default.as_ref() {
                            if let Some(bound_ty) = upper_bound.as_ref() {
                                if !self.typevar_default_satisfies_bound(default_ty, bound_ty) {
                                    self.errors.push(TypeError::other(
                                        "the bound and default are incompatible",
                                        value.span,
                                    ));
                                }
                            }
                            if !constraints.is_empty()
                                && !self.typevar_default_satisfies_constraints(default_ty, &constraints)
                            {
                                self.errors.push(TypeError::other(
                                    format!(
                                        "expected one of {} got {}",
                                        constraints
                                            .iter()
                                            .map(|ty| self.subst.display_type(ty))
                                            .collect::<Vec<_>>()
                                            .join(" or "),
                                        self.subst.display_type(default_ty),
                                    ),
                                    value.span,
                                ));
                            }
                        }
                        self.env.bind(name.clone(), Type::Var(tv_id), false);
                        return Ok(());
                    }
                }
            }
        }

        // ── Bidirectional: resolve annotation early to push expected type down ──
        let early_annot_ty = if let Some(annot) = type_annot {
            Some(self.resolve_type_annot_reporting(annot))
        } else if let Pattern::Name(name, _) = target {
            self.env.lookup(name).and_then(|binding| {
                if binding.annotated {
                    Some(binding.ty.clone())
                } else {
                    None
                }
            })
        } else {
            None
        };
        let saved_expected = self.expected_type.take();
        if let Some(ref aty) = early_annot_ty {
            if !matches!(aty, Type::Unknown | Type::Var(_)) {
                self.expected_type = Some(self.bidirectional_expected_type(aty));
            }
        }
        let typeform_annot = type_annot.is_some_and(Self::annot_is_typeform);
        let typeform_value = if typeform_annot {
            self.expr_as_type_form_value(value)
        } else {
            None
        };
        let value_ty = if let Some(inner) = typeform_value.as_ref() {
            Type::TypeType(Box::new(inner.clone()))
        } else {
            self.infer_expr_or_unknown_reporting(value)
        };
        self.expected_type = saved_expected;

        if let Some(annot) = type_annot {
            // ── Detect Final annotation ──
            let is_final = Self::annot_contains_final(annot);

            // Feature 2d: Final[ClassVar] nesting — disabled: FPs

            // ── Feature 4: ClassVar outside class body ──
            if Self::annot_contains_classvar(annot) && !self.in_class_body {
                self.errors.push(TypeError::other(
                    "ClassVar is only allowed in class body annotations",
                    span,
                ));
            }

            // ── Annotated assignment: `x: T = value` ──
            // Re-use early resolution if available, otherwise resolve now
            let annot_ty = early_annot_ty.clone().unwrap_or_else(||
                self.resolve_type_annot_reporting(annot)
            );
            let protocol_annot_ty =
                self.protocol_target_type_from_annot_preserving_object(annot, &annot_ty);
            if self.obvious_literal_type_mismatch(&annot_ty, value) {
                let vt = self.subst.resolve_type(&value_ty);
                let at = self.subst.resolve_type(&annot_ty);
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&at),
                    self.subst.display_type(&vt),
                    span,
                ));
            }
            if typeform_annot {
                let Type::TypeType(expected_inner) = self.subst.resolve_type(&annot_ty) else {
                    unreachable!();
                };
                let actual_type_form = if let Some(actual_inner) = typeform_value {
                    Some(actual_inner)
                } else if let Type::TypeType(actual_inner) = self.subst.resolve_type(&value_ty) {
                    Some(*actual_inner)
                } else {
                    None
                };
                if let Some(actual_inner) = actual_type_form {
                    if !self.type_form_assignable(&actual_inner, expected_inner.as_ref()) {
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(expected_inner.as_ref()),
                            self.subst.display_type(&actual_inner),
                            span,
                        ));
                    }
                    if is_final {
                        if let Pattern::Name(name, _) = target {
                            self.env.bind_final(name.clone(), annot_ty.clone());
                            if let ExprKind::Str(value_str) = &value.kind {
                                self.final_string_literals.insert(name.clone(), value_str.clone());
                            } else {
                                self.final_string_literals.remove(name);
                            }
                        } else {
                            self.bind_pattern_annotated(target, &annot_ty, false);
                        }
                    } else {
                        self.bind_pattern_annotated(target, &annot_ty, false);
                    }
                    return Ok(());
                } else {
                    self.errors.push(TypeError::other(
                        "invalid type expression for TypeForm",
                        value.span,
                    ));
                    if is_final {
                        if let Pattern::Name(name, _) = target {
                            self.env.bind_final(name.clone(), annot_ty.clone());
                        } else {
                            self.bind_pattern_annotated(target, &annot_ty, false);
                        }
                    } else {
                        self.bind_pattern_annotated(target, &annot_ty, false);
                    }
                    return Ok(());
                }
            }
            // Unify for inference (binds type vars)
            if self.nominal_variance_verdict(&value_ty, &annot_ty).is_none()
                && !self.nominal_type_args_conflict(&annot_ty, &value_ty)
            {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                let _ = u.unify(&value_ty, &annot_ty, span);
            }
            // Assignability check for error reporting
            let protocol_type_mismatch = if let (Some(proto_name), Some(value_class)) = (
                self.protocol_target_name_from_type(&protocol_annot_ty),
                self.class_object_name_from_type(&value_ty),
            ) {
                !self.instance_class_satisfies_protocol(
                    &value_ty,
                    &value_class,
                    &Type::Record { name: proto_name, fields: vec![] },
                )
            } else {
                false
            };
            let protocol_function_mismatch = self.function_ident_protocol_mismatch(value, &annot_ty);
            let function_callable_mismatch = self.function_ident_callable_mismatch(value, &annot_ty);
            let protocol_record_mismatch = self.protocol_record_callable_mismatch(&value_ty, &annot_ty);
            let concrete_protocol_metatype_mismatch =
                self.concrete_protocol_metatype_mismatch(&annot_ty, &value_ty);
            let typeddict_mismatch = match (
                self.subst.resolve_type(&annot_ty),
                self.subst.resolve_type(&value_ty),
            ) {
                (
                    Type::Record { name: dst_name, .. },
                    Type::Record { name: src_name, .. },
                ) if self.class_infos.get(&dst_name).is_some_and(|info| info.is_typeddict)
                    && self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict)
                    && !self.typeddict_uses_advanced_features(&dst_name)
                    && !self.typeddict_uses_advanced_features(&src_name) =>
                {
                    !self.typeddict_types_compatible(&src_name, &dst_name)
                }
                (Type::Dict(key_ty, value_ty), Type::Record { name: src_name, .. })
                    if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                {
                    !self.typeddict_assignable_to_dict(&src_name, &key_ty, &value_ty)
                }
                (Type::Mapping(key_ty, value_ty), Type::Record { name: src_name, .. })
                    if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                {
                    !self.typeddict_assignable_to_mapping(&src_name, &key_ty, &value_ty)
                }
                (Type::Record { name: dst_name, .. }, Type::Dict(_, _) | Type::Mapping(_, _))
                    if self.class_infos.get(&dst_name).is_some_and(|info| info.is_typeddict) =>
                {
                    !matches!(value.kind, ExprKind::Dict(_))
                }
                _ => false,
            };
            let typeddict_dict_ok = match (
                self.subst.resolve_type(&annot_ty),
                self.subst.resolve_type(&value_ty),
            ) {
                (Type::Dict(key_ty, value_ty), Type::Record { name: src_name, .. })
                    if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                {
                    self.typeddict_assignable_to_dict(&src_name, &key_ty, &value_ty)
                }
                (Type::Mapping(key_ty, value_ty), Type::Record { name: src_name, .. })
                    if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                {
                    self.typeddict_assignable_to_mapping(&src_name, &key_ty, &value_ty)
                }
                _ => false,
            };
            let protocol_instance_class_object_ok = if let (
                Type::Record { name: proto_name, .. },
                Some(value_class),
            ) = (self.subst.resolve_type(&annot_ty), self.class_object_name_from_type(&value_ty)) {
                self.is_protocol(&proto_name)
                    && self.class_object_satisfies_protocol(
                        &value_class,
                        &Type::Record { name: proto_name, fields: vec![] },
                        false,
                    )
            } else {
                false
            };
            let downgraded_protocol_target_mismatch = if let (
                Type::Record { name: target_name, .. },
                Type::Record { name: value_name, .. },
            ) = (self.subst.resolve_type(&annot_ty), self.subst.resolve_type(&value_ty)) {
                self.class_infos
                    .get(&target_name)
                    .is_some_and(|info| !info.is_protocol)
                    && self.hierarchy.is_subclass(&target_name, "Protocol")
                    && !self.hierarchy.is_subclass(&value_name, &target_name)
            } else {
                false
            };
            let nominal_variance_verdict = self.nominal_variance_verdict(&value_ty, &annot_ty);
            if !self.check_namedtuple_tuple_assignment(&value_ty, &annot_ty, span)
                && (typeddict_mismatch
                || self.nominal_type_args_conflict(&annot_ty, &value_ty)
                || (self.annot_spells_invariant_container(annot)
                    && self.strict_container_type_mismatch(&value_ty, &annot_ty))
                || matches!(nominal_variance_verdict, Some(false))
                || downgraded_protocol_target_mismatch
                || protocol_type_mismatch
                || protocol_function_mismatch
                || function_callable_mismatch
                || protocol_record_mismatch
                || concrete_protocol_metatype_mismatch
                || (!typeddict_dict_ok
                    && !protocol_instance_class_object_ok
                    && !matches!(nominal_variance_verdict, Some(true))
                    && !self.is_assignable_with_aliases(&value_ty, &annot_ty)))
            {
                let vt = self.subst.resolve_type(&value_ty);
                let at = self.subst.resolve_type(&annot_ty);
                self.errors.push(TypeError::mismatch(
                    self.subst.display_type(&at),
                    self.subst.display_type(&vt),
                    span,
                ));
            }
            // Protocol structural conformance check
            {
                let resolved_annot = self.subst.resolve_type(&protocol_annot_ty);
                if let Type::Record { name: proto_name, .. } = &resolved_annot {
                    if self.class_infos.get(proto_name).is_some_and(|info| info.is_protocol) {
                        let resolved_val = self.subst.resolve_type(&value_ty);
                        self.check_protocol_conformance_mut(&resolved_val, &resolved_annot, span);
                    }
                }
            }
            // TypedDict literal validation
            {
                let resolved_annot = self.subst.resolve_type(&annot_ty);
                if let Type::Record { name: ref td_name, .. } = resolved_annot {
                    if self.hierarchy.is_subclass(td_name, "TypedDict") && td_name != "TypedDict" {
                        if let ExprKind::Dict(pairs) = &value.kind {
                            let td_name_owned = td_name.clone();
                            self.check_typeddict_literal(pairs, &td_name_owned, span);
                        }
                    }
                }
            }
            if is_final {
                if let Pattern::Name(name, _) = target {
                    let final_ty = if matches!(annot_ty, Type::Unknown) {
                        self.module_literal_type(value)
                            .unwrap_or_else(|| self.subst.resolve_type(&value_ty))
                    } else {
                        annot_ty.clone()
                    };
                    self.env.bind_final(name.clone(), final_ty);
                    if let ExprKind::Str(value_str) = &value.kind {
                        self.final_string_literals.insert(name.clone(), value_str.clone());
                    } else {
                        self.final_string_literals.remove(name);
                    }
                } else {
                    let callable_sig = self.infer_expr_callable_signature(value, &annot_ty);
                    self.bind_pattern_annotated_with_callable_signature(
                        target,
                        &annot_ty,
                        false,
                        callable_sig.as_ref(),
                    );
                }
            } else {
                let callable_sig = self.infer_expr_callable_signature(value, &annot_ty);
                self.bind_pattern_annotated_with_callable_signature(
                    target,
                    &annot_ty,
                    false,
                    callable_sig.as_ref(),
                );
            }
        } else {
            // ── Bare assignment: `x = value` ──
            if let Pattern::Name(name, _) = target {
                self.check_namedtuple_factory_assignment(value, span);
                if let Some(class_info) =
                    self.synthesize_namedtuple_classinfo_from_assignment(name, value)
                {
                    self.class_infos.insert(name.clone(), class_info);
                }
            }
            // If x was previously annotated, check assignability against that type
            if let Pattern::Name(name, _) = target {
                self.final_string_literals.remove(name);
                if let Some(existing) = self.env.lookup(name) {
                    let outer_binding = self.env.lookup_outer(name);
                    // Final check — cannot reassign Final variables
                    if existing.is_final {
                        self.errors.push(TypeError::other(
                            format!("cannot assign to Final variable '{}'", name),
                            span,
                        ));
                    }
                    // Annotated type check
                    if existing.annotated {
                        let existing_ty = outer_binding
                            .map(|binding| binding.ty.clone())
                            .unwrap_or_else(|| existing.ty.clone());
                        let typeddict_mismatch = match (
                            self.subst.resolve_type(&existing_ty),
                            self.subst.resolve_type(&value_ty),
                        ) {
                            (
                                Type::Record { name: dst_name, .. },
                                Type::Record { name: src_name, .. },
                            ) if self.class_infos.get(&dst_name).is_some_and(|info| info.is_typeddict)
                                && self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict)
                                && !self.typeddict_uses_advanced_features(&dst_name)
                                && !self.typeddict_uses_advanced_features(&src_name) =>
                            {
                                !self.typeddict_types_compatible(&src_name, &dst_name)
                            }
                            (Type::Dict(key_ty, value_ty), Type::Record { name: src_name, .. })
                                if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                            {
                                !self.typeddict_assignable_to_dict(&src_name, &key_ty, &value_ty)
                            }
                            (Type::Mapping(key_ty, value_ty), Type::Record { name: src_name, .. })
                                if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                            {
                                !self.typeddict_assignable_to_mapping(&src_name, &key_ty, &value_ty)
                            }
                            (Type::Record { name: dst_name, .. }, Type::Dict(_, _) | Type::Mapping(_, _))
                                if self.class_infos.get(&dst_name).is_some_and(|info| info.is_typeddict) =>
                            {
                                !matches!(value.kind, ExprKind::Dict(_))
                            }
                            _ => false,
                        };
                        let typeddict_dict_ok = match (
                            self.subst.resolve_type(&existing_ty),
                            self.subst.resolve_type(&value_ty),
                        ) {
                            (Type::Dict(key_ty, value_ty), Type::Record { name: src_name, .. })
                                if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                            {
                                self.typeddict_assignable_to_dict(&src_name, &key_ty, &value_ty)
                            }
                            (Type::Mapping(key_ty, value_ty), Type::Record { name: src_name, .. })
                                if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                            {
                                self.typeddict_assignable_to_mapping(&src_name, &key_ty, &value_ty)
                            }
                            _ => false,
                        };
                        let protocol_type_mismatch = if let (Some(proto_name), Some(value_class)) = (
                            self.protocol_target_name_from_type(&existing_ty),
                            self.class_object_name_from_type(&value_ty),
                        ) {
                            !self.instance_class_satisfies_protocol(
                                &value_ty,
                                &value_class,
                                &Type::Record { name: proto_name, fields: vec![] },
                            )
                        } else {
                            false
                        };
                        let protocol_function_mismatch =
                            self.function_ident_protocol_mismatch(value, &existing_ty);
                        let function_callable_mismatch =
                            self.function_ident_callable_mismatch(value, &existing_ty);
                        let protocol_record_mismatch =
                            self.protocol_record_callable_mismatch(&value_ty, &existing_ty);
                        let concrete_protocol_metatype_mismatch =
                            self.concrete_protocol_metatype_mismatch(&existing_ty, &value_ty);
                        let protocol_instance_class_object_ok = if let (
                            Type::Record { name: proto_name, .. },
                            Some(value_class),
                        ) = (self.subst.resolve_type(&existing_ty), self.class_object_name_from_type(&value_ty)) {
                            self.is_protocol(&proto_name)
                                && self.class_object_satisfies_protocol(
                                    &value_class,
                                    &Type::Record { name: proto_name, fields: vec![] },
                                    false,
                                )
                        } else {
                            false
                        };
                        let downgraded_protocol_target_mismatch = if let (
                            Type::Record { name: target_name, .. },
                            Type::Record { name: value_name, .. },
                        ) = (self.subst.resolve_type(&existing_ty), self.subst.resolve_type(&value_ty)) {
                            self.class_infos
                                .get(&target_name)
                                .is_some_and(|info| !info.is_protocol)
                                && self.hierarchy.is_subclass(&target_name, "Protocol")
                                && !self.hierarchy.is_subclass(&value_name, &target_name)
                        } else {
                            false
                        };
                        let assignment_conflicts = typeddict_mismatch
                            || self.nominal_type_args_conflict(&existing_ty, &value_ty)
                            || self.nominal_variance_mismatch(&value_ty, &existing_ty)
                            || downgraded_protocol_target_mismatch
                            || protocol_type_mismatch
                            || protocol_function_mismatch
                            || function_callable_mismatch
                            || protocol_record_mismatch
                            || concrete_protocol_metatype_mismatch
                            || (!typeddict_dict_ok
                                && !protocol_instance_class_object_ok
                                && !assignable::is_assignable(&value_ty, &existing_ty, &self.subst, &self.hierarchy));
                        if assignment_conflicts {
                            let et = self.subst.resolve_type(&existing_ty);
                            let vt = self.subst.resolve_type(&value_ty);
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(&et),
                                self.subst.display_type(&vt),
                                span,
                            ));
                        } else if outer_binding.is_some() {
                            self.env.bind_annotated(name.clone(), value_ty.clone(), existing.mutable);
                        }
                        // Protocol structural conformance check
                        let resolved_existing = self.subst.resolve_type(&existing_ty);
                        if let Type::Record { ref name, .. } = resolved_existing {
                            if self.class_infos.get(name).is_some_and(|info| info.is_protocol) {
                                let resolved_val = self.subst.resolve_type(&value_ty);
                                self.check_protocol_conformance_mut(&resolved_val, &resolved_existing, span);
                            }
                            if self.hierarchy.is_subclass(name, "TypedDict") && name != "TypedDict" {
                                if let ExprKind::Dict(pairs) = &value.kind {
                                    let td_name_owned = name.clone();
                                    self.check_typeddict_literal(pairs, &td_name_owned, span);
                                }
                            }
                        }
                    }
                }
            }
            // Don't rebind if the variable is annotated — keep the declared type
            let keep = if let Pattern::Name(name, _) = target {
                self.env.lookup(name).map_or(false, |b| b.annotated)
            } else { false };
            if !keep {
                if let Pattern::Name(name, _) = target {
                    let is_newtype_def = self.type_defs.get(name)
                        .is_some_and(|typedef| typedef.base_type.is_some())
                        && matches!(
                            &value.kind,
                            ExprKind::Call { func, .. }
                                if matches!(&func.kind, ExprKind::Ident(fn_name) if fn_name == "NewType")
                        );
                    let is_enum_def = self.class_infos.get(name)
                        .is_some_and(|class_info| class_info.is_enum)
                        && matches!(
                            &value.kind,
                            ExprKind::Call { func, .. }
                                if matches!(&func.kind, ExprKind::Ident(fn_name)
                                    if matches!(fn_name.as_str(), "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag"))
                        );
                    let is_namedtuple_def = self.class_infos.get(name)
                        .is_some_and(|class_info| class_info.is_namedtuple)
                        && matches!(
                            &value.kind,
                            ExprKind::Call { func, .. }
                                if matches!(&func.kind, ExprKind::Ident(fn_name) if matches!(fn_name.as_str(), "NamedTuple" | "namedtuple"))
                        );
                    if is_newtype_def || is_enum_def || is_namedtuple_def {
                        let binding_ty = self.class_symbol_binding_type(name);
                        self.env.bind(name.clone(), binding_ty, false);
                    } else {
                        let callable_sig = self.infer_expr_callable_signature(value, &value_ty);
                        self.bind_pattern_with_callable_signature(
                            target,
                            &value_ty,
                            false,
                            callable_sig.as_ref(),
                        );
                    }
                } else {
                    let callable_sig = self.infer_expr_callable_signature(value, &value_ty);
                    self.bind_pattern_with_callable_signature(
                        target,
                        &value_ty,
                        false,
                        callable_sig.as_ref(),
                    );
                }
            }

            // Track specialized (non-generic) type aliases for parameterization checking.
            // e.g. `MyList = list[int]` → specialized; `Vector = list[T]` → generic (skip)
            if let Pattern::Name(name, _) = target {
                let is_alias = matches!(&value.kind, ExprKind::Ident(_) | ExprKind::Index { .. })
                    && self.is_valid_type_alias_expr_in_scope(value);
                if is_alias && self.expr_contains_typevar(value) {
                    self.validate_type_alias_expr_variadics(value);
                }
                if is_alias && !self.expr_contains_typevar(value) {
                    self.specialized_aliases.insert(name.clone());
                }
            }
        }
        Ok(())
    }

    fn check_newtype_assignment_definition(&mut self, target: &Pattern, value: &Expr) {
        let Pattern::Name(target_name, _) = target else {
            return;
        };
        let ExprKind::Call { func, args, .. } = &value.kind else {
            return;
        };
        if !matches!(&func.kind, ExprKind::Ident(name) if name == "NewType") {
            return;
        }

        if args.len() != 2 {
            self.errors.push(TypeError::other(
                "NewType expects exactly two arguments",
                value.span,
            ));
            return;
        }

        if let ExprKind::Str(declared_name) = &args[0].kind {
            if declared_name != target_name {
                self.errors.push(TypeError::other(
                    format!("NewType name '{}' does not match target '{}'", declared_name, target_name),
                    args[0].span,
                ));
            }
        }

        let invalid = self.invalid_newtype_base_expr(&args[1]);
        if let Some(msg) = invalid {
            self.errors.push(TypeError::other(msg, args[1].span));
        }
    }

    fn invalid_newtype_base_expr(&self, expr: &Expr) -> Option<&'static str> {
        if self.expr_contains_typevar(expr) {
            return Some("NewType base type cannot be generic");
        }
        if matches!(
            &expr.kind,
            ExprKind::Index { obj, .. }
                if matches!(&obj.kind, ExprKind::Ident(name) if name == "Literal")
        ) {
            return Some("NewType base type cannot be a literal type");
        }
        if matches!(&expr.kind, ExprKind::BinOp { op: BinOp::BitOr, .. }) {
            return Some("NewType base type cannot be a union");
        }
        if let ExprKind::Ident(name) = &expr.kind {
            if name == "Any" {
                return Some("NewType base type cannot be Any");
            }
            if self.type_vars.contains_key(name.as_str()) {
                return Some("NewType base type cannot be generic");
            }
            if self.is_known_protocol_base_name(name)
                || self.class_infos.get(name).is_some_and(|info| info.is_protocol)
            {
                return Some("NewType base type cannot be a protocol");
            }
            if self.class_infos.get(name).is_some_and(|info| info.is_typeddict) {
                return Some("NewType base type cannot be a TypedDict");
            }
        }

        let Some(base_ty) = self.expr_as_type(expr) else {
            return None;
        };
        let resolved = self.subst.resolve_type(&base_ty);
        match &resolved {
            Type::Any => Some("NewType base type cannot be Any"),
            Type::Union(_) => Some("NewType base type cannot be a union"),
            Type::Literal(_) | Type::LiteralString => Some("NewType base type cannot be a literal type"),
            Type::Var(_) => Some("NewType base type cannot be generic"),
            Type::Record { name, .. } => {
                if self.class_infos.get(name).is_some_and(|info| info.is_protocol) {
                    Some("NewType base type cannot be a protocol")
                } else if self.class_infos.get(name).is_some_and(|info| info.is_typeddict) {
                    Some("NewType base type cannot be a TypedDict")
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub(super) fn is_known_protocol_base_name(&self, name: &str) -> bool {
        matches!(
            name,
            "Hashable"
                | "Iterable"
                | "Iterator"
                | "Reversible"
                | "Sized"
                | "Container"
                | "Collection"
                | "Sequence"
                | "MutableSequence"
                | "Mapping"
                | "MutableMapping"
                | "Set"
                | "MutableSet"
                | "Awaitable"
                | "AsyncIterable"
                | "AsyncIterator"
                | "Protocol"
                | "Callable"
        )
    }


    fn check_typeddict_assignment_definition(&mut self, target: &Pattern, value: &Expr) {
        let Pattern::Name(target_name, _) = target else {
            return;
        };
        let ExprKind::Call { func, args, kwargs } = &value.kind else {
            return;
        };
        if !matches!(&func.kind, ExprKind::Ident(name) if name == "TypedDict") {
            return;
        }

        if let Some(name_arg) = args.first() {
            if let ExprKind::Str(declared_name) = &name_arg.kind {
                if declared_name != target_name {
                    self.errors.push(TypeError::other(
                        format!("TypedDict name '{}' does not match target '{}'", declared_name, target_name),
                        name_arg.span,
                    ));
                }
            }
        }

        if let Some(fields_arg) = args.get(1) {
            match &fields_arg.kind {
                ExprKind::Dict(items) => {
                    for (key, _) in items {
                        if !matches!(key.kind, ExprKind::Str(_)) {
                            self.errors.push(TypeError::other(
                                "TypedDict field names must be string literals",
                                key.span,
                            ));
                        }
                    }
                }
                _ => {
                    self.errors.push(TypeError::other(
                        "TypedDict fields must be provided as a dictionary literal",
                        fields_arg.span,
                    ));
                }
            }
        }

        for (kw_name, kw_value) in kwargs {
            if !matches!(kw_name.as_str(), "total" | "closed" | "extra_items") {
                self.errors.push(TypeError::other(
                    format!("unexpected TypedDict keyword argument '{}'", kw_name),
                    kw_value.span,
                ));
            } else if matches!(kw_name.as_str(), "total" | "closed")
                && !matches!(kw_value.kind, ExprKind::Bool(_))
            {
                self.errors.push(TypeError::other(
                    format!("Argument to \"{}\" must be a literal True or False", kw_name),
                    kw_value.span,
                ));
            }
        }
    }

    fn check_namedtuple_factory_assignment(&mut self, value: &Expr, span: Span) {
        let ExprKind::Call { func, args, kwargs } = &value.kind else {
            return;
        };
        let callee = match &func.kind {
            ExprKind::Ident(name) if matches!(name.as_str(), "namedtuple" | "NamedTuple") => name.as_str(),
            _ => return,
        };
        if callee != "namedtuple" {
            return;
        }
        let rename = kwargs.iter()
            .find(|(kw_name, _)| kw_name == "rename")
            .is_some_and(|(_, expr)| matches!(expr.kind, ExprKind::Bool(true)));
        if rename {
            return;
        }
        let Some(fields_expr) = args.get(1) else {
            return;
        };
        let Some(field_names) = self.parse_namedtuple_field_names(fields_expr) else {
            return;
        };
        let mut seen = std::collections::HashSet::new();
        for field_name in field_names {
            if !Self::is_valid_namedtuple_field_name(&field_name) {
                self.errors.push(TypeError::other(
                    format!("illegal NamedTuple field name '{}'", field_name),
                    span,
                ));
            } else if !seen.insert(field_name.clone()) {
                self.errors.push(TypeError::other(
                    format!("duplicate NamedTuple field name '{}'", field_name),
                    span,
                ));
            }
        }
    }

    pub(super) fn check_reassign(
        &mut self,
        target: &Expr,
        value: &Expr,
        span: Span,
    ) -> Result<(), TypeError> {
        // Handle tuple destructuring: (a, b, c) = expr
        // The parser emits this as Reassign with an Expr::Tuple target.
        // If any of the names are undefined, treat them as new bindings.
        if let ExprKind::Tuple(elts) = &target.kind {
            // Check Final for each element first
            for elt in elts {
                if let ExprKind::Ident(name) = &elt.kind {
                    if let Some(existing) = self.env.lookup(name) {
                        if existing.is_final {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to Final variable '{}'", name),
                                span,
                            ));
                        }
                    }
                }
            }

            let value_ty = self.infer_expr(value)?;
            let resolved = self.subst.resolve_type(&value_ty);
            if let Some(items) = self.namedtuple_items(&resolved) {
                if elts.len() != items.len() {
                    let msg = if elts.len() < items.len() {
                        "too few values to unpack"
                    } else {
                        "too many values to unpack"
                    };
                    self.errors.push(TypeError::other(msg, span));
                }
            }
            for (i, elt) in elts.iter().enumerate() {
                if let ExprKind::Ident(name) = &elt.kind {
                    let elt_ty = if let Some(items) = self.namedtuple_items(&resolved) {
                        items.get(i).cloned().unwrap_or(Type::Unknown)
                    } else if let Type::Tuple(ref tup_elts) = resolved {
                        tup_elts.get(i).cloned().unwrap_or(Type::Unknown)
                    } else {
                        // Unknown or other type — bind each element as Unknown
                        Type::Unknown
                    };
                    // If already defined, unify; otherwise create new binding
                    if self.env.lookup(name).is_some() {
                        let existing = self.env.lookup(name).unwrap().ty.clone();
                        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                        u.unify(&existing, &elt_ty, span)?;
                    } else {
                        self.env.bind(name.clone(), elt_ty.clone(), false);
                        self.bindings.push((name.clone(), elt_ty, elt.span));
                    }
                }
            }
            return Ok(());
        }

        let _ = self.infer_expr(target);
        let value_ty = self.infer_expr_or_unknown_reporting(value);

        // ── Feature 2a: self.field = value outside __init__ when field is Final ──
        if let ExprKind::Member { obj, field } = &target.kind {
            if let Some((class_name, _)) = self.class_symbol_expr_name(obj) {
                if let Some(class_info) = self.class_infos.get(class_name)
                    && !class_info.is_enum
                    && !class_info.is_protocol
                    && !class_info.is_dataclass
                    && let Some(field_info) = self.lookup_class_field_member(class_name, field)
                    && field_info.defined_in == class_name
                    && !field_info.is_classvar
                    && !field_info.has_default
                {
                    self.errors.push(TypeError::other(
                        format!("cannot assign instance attribute '{}' on class object", field),
                        span,
                    ));
                }
            }
            if let ExprKind::Ident(class_name) = &obj.kind
                && self.is_class_symbol_name(class_name)
                && let Some(info) = self.class_infos.get(class_name)
                && let Some(field_info) = info.fields.get(field)
                && field_info.is_final
            {
                self.errors.push(TypeError::other(
                    format!("cannot assign to Final field '{}'", field),
                    span,
                ));
            }
            let obj_ty = self.infer_expr_or_unknown_reporting(obj);
            match self.subst.resolve_type(&obj_ty) {
                Type::TypeType(inner) => {
                    if let Type::Record { name, .. } = inner.as_ref()
                        && let Some(field_info) = self.lookup_class_field_member(name, field).cloned()
                    {
                        if field_info.is_final {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to Final field '{}'", field),
                                span,
                            ));
                        }
                    }
                }
                Type::Record { name, .. } => {
                if let Some(info) = self.class_infos.get(&name) {
                    let allows_property_setter_assignment = info
                        .methods
                        .get(field)
                        .is_some_and(|member| member.is_property && member.has_setter);
                    if info.methods.get(field).is_some_and(|member| member.setter_is_deprecated) {
                        self.errors.push(TypeError::other(
                            format!("use of deprecated property setter '{}.{}'", name, field),
                            span,
                        ));
                    }
                    if let Some(field_info) = self.lookup_class_field_member(&name, field) {
                        let field_info = field_info.clone();
                        if field_info.is_final && (field_info.has_default || !matches!(&obj.kind, ExprKind::Ident(obj_name) if obj_name == "self")) {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to Final field '{}'", field),
                                span,
                            ));
                        }
                        if field_info.is_classvar && !matches!(&obj.kind, ExprKind::Ident(class_name) if self.is_class_symbol_name(class_name)) {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to class variable '{}' via instance", field),
                                span,
                            ));
                        }
                        let raw_expected_ty = field_info.assignment_ty.as_ref().unwrap_or(&field_info.ty);
                        let expected_ty = self.specialize_member_type_for_receiver(&field_info, raw_expected_ty, &obj_ty);
                        let expected_ty =
                            self.rebind_member_self_type(&field_info, &expected_ty, &obj_ty);
                        if !assignable::is_assignable(&value_ty, &expected_ty, &self.subst, &self.hierarchy) {
                            let vt = self.subst.resolve_type(&value_ty);
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(&expected_ty),
                                self.subst.display_type(&vt),
                                span,
                            ));
                        }
                    } else if info.is_protocol && !info.methods.contains_key(field) {
                        self.errors.push(TypeError::other(
                            format!("cannot assign to unknown attribute '{}' on {}", field, name),
                            span,
                        ));
                    }
                    if info.is_namedtuple {
                        self.errors.push(TypeError::other(
                            format!("cannot assign to NamedTuple field '{}'", field),
                            span,
                        ));
                    }
                    if let Some(slots) = &info.slots {
                        if !slots.iter().any(|slot| slot == field) && !allows_property_setter_assignment {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to attribute '{}' because it is not in __slots__", field),
                                span,
                            ));
                        }
                    }
                    if info.is_dataclass && info.dataclass_frozen {
                        self.errors.push(TypeError::other(
                            format!("cannot assign to field '{}' of frozen dataclass '{}'", field, name),
                            span,
                        ));
                    }
                }
                }
                _ => {}
            }
            if matches!(&obj.kind, ExprKind::Ident(n) if n == "self") {
                if let Some(class_name) = &self.current_class_name {
                    if let Some(info) = self.class_infos.get(class_name) {
                        let allows_property_setter_assignment = info
                            .methods
                            .get(field)
                            .is_some_and(|member| member.is_property && member.has_setter);
                        if let Some(slots) = &info.slots {
                            if !slots.iter().any(|slot| slot == field)
                                && !allows_property_setter_assignment
                            {
                                self.errors.push(TypeError::other(
                                    format!("cannot assign to attribute '{}' because it is not in __slots__", field),
                                    span,
                                ));
                            }
                        }
                    }
                    if let Some(field_info) = self.lookup_class_field_member(class_name, field) {
                        let field_is_classvar = field_info.is_classvar;
                        let field_is_final = field_info.is_final;
                        let field_has_default = field_info.has_default;
                        let self_ty = self
                            .env
                            .lookup("self")
                            .map(|binding| binding.ty.clone())
                            .unwrap_or_else(|| Type::Record {
                                name: class_name.clone(),
                                fields: vec![],
                            });
                        let field_ty = self.specialize_member_type_for_receiver(field_info, &field_info.ty, &self_ty);
                        let field_ty = self.rebind_member_self_type(field_info, &field_ty, &self_ty);
                        if field_is_final && field_has_default {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to Final field '{}'", field),
                                span,
                            ));
                        }
                        if field_is_classvar {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to class variable '{}' via instance", field),
                                span,
                            ));
                        }
                        if !assignable::is_assignable(&value_ty, &field_ty, &self.subst, &self.hierarchy) {
                            let vt = self.subst.resolve_type(&value_ty);
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(&field_ty),
                                self.subst.display_type(&vt),
                                span,
                            ));
                        }
                    }
                }
            }
            if matches!(&obj.kind, ExprKind::Ident(n) if n == "self") {
                if self.in_non_init_method {
                    if let Some(class_name) = &self.current_class_name {
                        if let Some(finals) = self.final_fields.get(class_name) {
                            if finals.contains(field) {
                                self.errors.push(TypeError::other(
                                    format!("cannot assign to Final field '{}' outside __init__", field),
                                    span,
                                ));
                            }
                        }
                    }
                }
            }
        }

        // Check Final for tuple destructuring targets too
        if let ExprKind::Tuple(elts) = &target.kind {
            for elt in elts {
                if let ExprKind::Ident(name) = &elt.kind {
                    if let Some(existing) = self.env.lookup(name) {
                        if existing.is_final {
                            self.errors.push(TypeError::other(
                                format!("cannot assign to Final variable '{}'", name),
                                span,
                            ));
                        }
                    }
                }
            }
        }

        // TypedDict subscript assignment: m["key"] = value
        if let ExprKind::Index { obj, index } = &target.kind {
            let obj_ty = self.infer_expr(obj).unwrap_or(Type::Unknown);
            if let Type::Record { name, .. } = self.subst.resolve_type(&obj_ty) {
                if self.class_infos.get(&name).is_some_and(|info| info.is_namedtuple) {
                    self.errors.push(TypeError::other(
                        "cannot assign to NamedTuple index",
                        span,
                    ));
                }
            }
            if let ExprKind::Ident(var_name) = &obj.kind {
                if let Some(existing) = self.env.lookup(var_name) {
                    let resolved_ty = self.subst.resolve_type(&existing.ty);
                    if let Type::Record { ref name, .. } = resolved_ty {
                        if self.hierarchy.is_subclass(name, "TypedDict") && name != "TypedDict" {
                            if let ExprKind::Str(key_name) = &index.kind {
                                let td_name = name.clone();
                                if let Some(td_fields) = self.collect_typeddict_fields(&td_name) {
                                    if let Some(field) = td_fields.get(key_name) {
                                        if field.is_readonly {
                                            self.errors.push(TypeError::other(
                                                format!("cannot assign to read-only key '{}' of TypedDict '{}'", key_name, td_name),
                                                span,
                                            ));
                                        }
                                        let f_ty = field.ty.clone();
                                        if !assignable::is_assignable(&value_ty, &f_ty, &self.subst, &self.hierarchy) {
                                            let vt = self.subst.resolve_type(&value_ty);
                                            self.errors.push(TypeError::mismatch(
                                                self.subst.display_type(&f_ty),
                                                self.subst.display_type(&vt),
                                                span,
                                            ));
                                        }
                                    } else if let Some(extra_ty) = self.collect_typeddict_extra_items(&td_name) {
                                        if !assignable::is_assignable(&value_ty, &extra_ty, &self.subst, &self.hierarchy) {
                                            let vt = self.subst.resolve_type(&value_ty);
                                            self.errors.push(TypeError::mismatch(
                                                self.subst.display_type(&extra_ty),
                                                self.subst.display_type(&vt),
                                                span,
                                            ));
                                        }
                                    } else {
                                        self.errors.push(TypeError::other(
                                            format!("extra key '{}' for TypedDict '{}'", key_name, td_name),
                                            span,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Check Final + assignability
        if let ExprKind::Ident(name) = &target.kind {
            if let Some(existing) = self.env.lookup(name) {
                let outer_binding = self.env.lookup_outer(name);
                if existing.is_final {
                    self.errors.push(TypeError::other(
                        format!("cannot assign to Final variable '{}'", name),
                        span,
                    ));
                }
                if existing.annotated {
                    let existing_ty = outer_binding
                        .map(|binding| binding.ty.clone())
                        .unwrap_or_else(|| existing.ty.clone());
                    let typeddict_mismatch = match (
                        self.subst.resolve_type(&existing_ty),
                        self.subst.resolve_type(&value_ty),
                    ) {
                        (
                            Type::Record { name: dst_name, .. },
                            Type::Record { name: src_name, .. },
                        ) if self.class_infos.get(&dst_name).is_some_and(|info| info.is_typeddict)
                            && self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                        {
                            !self.typeddict_types_compatible(&src_name, &dst_name)
                        }
                        (Type::Dict(_, _), Type::Record { name: src_name, .. })
                            if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                        {
                            true
                        }
                        (Type::Mapping(key_ty, value_ty), Type::Record { name: src_name, .. })
                            if self.class_infos.get(&src_name).is_some_and(|info| info.is_typeddict) =>
                        {
                            self.typeddict_assignable_to_mapping(&src_name, &key_ty, &value_ty)
                        }
                        _ => false,
                    };
                    let protocol_type_mismatch = if let (Some(proto_name), Some(value_class)) = (
                        self.protocol_target_name_from_type(&existing_ty),
                        self.class_object_name_from_type(&value_ty),
                    ) {
                        !self.instance_class_satisfies_protocol(
                            &value_ty,
                            &value_class,
                            &Type::Record { name: proto_name, fields: vec![] },
                        )
                    } else {
                        false
                    };
                    let protocol_function_mismatch =
                        self.function_ident_protocol_mismatch(value, &existing_ty);
                    let function_callable_mismatch =
                        self.function_ident_callable_mismatch(value, &existing_ty);
                    let protocol_record_mismatch =
                        self.protocol_record_callable_mismatch(&value_ty, &existing_ty);
                    let concrete_protocol_metatype_mismatch =
                        self.concrete_protocol_metatype_mismatch(&existing_ty, &value_ty);
                    let protocol_instance_class_object_ok = if let (
                        Type::Record { name: proto_name, .. },
                        Some(value_class),
                    ) = (self.subst.resolve_type(&existing_ty), self.class_object_name_from_type(&value_ty)) {
                        self.is_protocol(&proto_name)
                            && self.class_object_satisfies_protocol(
                                &value_class,
                                &Type::Record { name: proto_name, fields: vec![] },
                                false,
                            )
                    } else {
                        false
                    };
                    let downgraded_protocol_target_mismatch = if let (
                        Type::Record { name: target_name, .. },
                        Type::Record { name: value_name, .. },
                    ) = (self.subst.resolve_type(&existing_ty), self.subst.resolve_type(&value_ty)) {
                        self.class_infos
                            .get(&target_name)
                            .is_some_and(|info| !info.is_protocol)
                            && self.hierarchy.is_subclass(&target_name, "Protocol")
                            && !self.hierarchy.is_subclass(&value_name, &target_name)
                    } else {
                        false
                    };
                    if typeddict_mismatch
                        || self.nominal_type_args_conflict(&existing_ty, &value_ty)
                        || self.nominal_variance_mismatch(&value_ty, &existing_ty)
                        || downgraded_protocol_target_mismatch
                        || protocol_type_mismatch
                        || protocol_function_mismatch
                        || function_callable_mismatch
                        || protocol_record_mismatch
                        || concrete_protocol_metatype_mismatch
                        || (!protocol_instance_class_object_ok
                            && !assignable::is_assignable(&value_ty, &existing_ty, &self.subst, &self.hierarchy))
                    {
                        let et = self.subst.resolve_type(&existing_ty);
                        let vt = self.subst.resolve_type(&value_ty);
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(&et),
                            self.subst.display_type(&vt),
                            span,
                        ));
                    }
                    // Protocol structural conformance check
                    let resolved_existing = self.subst.resolve_type(&existing_ty);
                    if let Type::Record { ref name, .. } = resolved_existing {
                        if self.class_infos.get(name).is_some_and(|info| info.is_protocol) {
                            let resolved_val = self.subst.resolve_type(&value_ty);
                            self.check_protocol_conformance_mut(&resolved_val, &resolved_existing, span);
                        }
                    }
                    // TypedDict literal validation on reassignment
                    if let Type::Record { ref name, .. } = resolved_existing {
                        if self.hierarchy.is_subclass(name, "TypedDict") && name != "TypedDict" {
                            if let ExprKind::Dict(pairs) = &value.kind {
                                let td_name_owned = name.clone();
                                self.check_typeddict_literal(pairs, &td_name_owned, span);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_annotated_reassign(
        &mut self,
        target: &Expr,
        type_annot: &TypeAnnot,
        value: &Expr,
        span: Span,
    ) -> Result<(), TypeError> {
        self.validate_runtime_annotation_visibility(type_annot);
        self.validate_self_usage_in_annot(type_annot, self.current_class_name.is_some());
        let allowed_typevars = self.current_annotation_allowed_generic_names();
        let forbidden_typevars = self.current_forbidden_generic_names();
        self.validate_typevar_scope_in_annot(type_annot, &allowed_typevars, &forbidden_typevars);

        if Self::annot_contains_classvar(type_annot) && !self.in_class_body {
            self.errors.push(TypeError::other(
                "ClassVar is only allowed in class body annotations",
                span,
            ));
        }

        if let ExprKind::Member { obj, field } = &target.kind {
            if matches!(&obj.kind, ExprKind::Ident(name) if name == "self")
                && self.in_non_init_method
                && Self::annot_contains_final(type_annot)
            {
                self.errors.push(TypeError::other(
                    "Final attribute declaration is only allowed in __init__",
                    span,
                ));
            }
            if matches!(&obj.kind, ExprKind::Ident(name) if name == "self")
                && let Some(class_name) = &self.current_class_name
                && self.class_infos.get(class_name).is_some_and(|info| info.is_protocol)
                && self.lookup_class_field_member(class_name, field).is_none()
            {
                self.errors.push(TypeError::other(
                    "use of self variables not allowed",
                    target.span,
                ));
            }
        }

        let annot_ty = self.resolve_type_annot_reporting(type_annot);
        let saved_expected = self.expected_type.replace(annot_ty.clone());
        let value_ty = self.infer_expr_or_unknown_reporting(value);
        self.expected_type = saved_expected;

        if !self.is_assignable_with_aliases(&value_ty, &annot_ty) {
            let at = self.subst.resolve_type(&annot_ty);
            let vt = self.subst.resolve_type(&value_ty);
            self.errors.push(TypeError::mismatch(
                self.subst.display_type(&at),
                self.subst.display_type(&vt),
                span,
            ));
        }

        self.check_reassign(target, value, span)
    }
}
