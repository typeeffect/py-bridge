use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OverloadFlavor {
    Plain,
    StaticMethod,
    ClassMethod,
}

fn overload_flavor(decorators: &[Expr]) -> OverloadFlavor {
    if decorators
        .iter()
        .any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "staticmethod"))
    {
        OverloadFlavor::StaticMethod
    } else if decorators
        .iter()
        .any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "classmethod"))
    {
        OverloadFlavor::ClassMethod
    } else {
        OverloadFlavor::Plain
    }
}

fn is_protocol_class(class: &ClassDef) -> bool {
    class.bases.iter().any(|b| match &b.kind {
        ExprKind::Ident(n) => n == "Protocol",
        ExprKind::Index { obj, .. } => matches!(&obj.kind, ExprKind::Ident(n) if n == "Protocol"),
        _ => false,
    })
}

impl Checker {
    fn overload_impl_consistency_meta_supported(meta: &OverloadSigMeta) -> bool {
        !meta.has_varargs
            && !meta.has_varkwargs
            && meta.params.iter().all(|param| {
                !param.has_default
                    && matches!(
                        param.kind,
                        uir::ParamKind::Positional | uir::ParamKind::PositionalOnly
                    )
            })
    }

    fn overload_impl_consistency_supported(ty: &Type) -> bool {
        match ty {
            Type::Unknown | Type::Var(_) => false,
            Type::Any
            | Type::None
            | Type::Bool
            | Type::Int
            | Type::Float
            | Type::Complex
            | Type::Str
            | Type::Bytes
            | Type::LiteralString
            | Type::Never => true,
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner)
            | Type::Optional(inner)
            | Type::TypeGuard(inner)
            | Type::TypeIs(inner) => Self::overload_impl_consistency_supported(inner),
            Type::Dict(a, b) | Type::Mapping(a, b) => {
                Self::overload_impl_consistency_supported(a)
                    && Self::overload_impl_consistency_supported(b)
            }
            Type::Tuple(items) | Type::Union(items) => items
                .iter()
                .all(Self::overload_impl_consistency_supported),
            Type::TupleShape(shape) => {
                shape
                    .prefix
                    .iter()
                    .all(Self::overload_impl_consistency_supported)
                    && shape.middle.as_ref().is_none_or(|middle| match middle {
                        TupleMiddle::Unbounded(inner) => {
                            Self::overload_impl_consistency_supported(inner)
                        }
                        TupleMiddle::TypeVarTuple(_) => false,
                    })
                    && shape
                        .suffix
                        .iter()
                        .all(Self::overload_impl_consistency_supported)
            }
            Type::Fun { params, ret, .. } => {
                params
                    .iter()
                    .all(Self::overload_impl_consistency_supported)
                    && Self::overload_impl_consistency_supported(ret)
            }
            Type::Literal(_) | Type::Record { .. } | Type::ValueObject { .. } | Type::Tensor(_) => true,
        }
    }

    fn overload_signature_inconsistent_with_impl(
        &self,
        overload_ty: &Type,
        impl_ty: &Type,
    ) -> bool {
        let overload_ty = self.subst.resolve_type(overload_ty);
        let impl_ty = self.subst.resolve_type(impl_ty);
        let (overload_params, overload_ret) = match overload_ty {
            Type::Fun { params, ret, .. } => (params, ret),
            _ => return false,
        };
        let (impl_params, impl_ret) = match impl_ty {
            Type::Fun { params, ret, .. } => (params, ret),
            _ => return false,
        };
        if !overload_params
            .iter()
            .all(Self::overload_impl_consistency_supported)
            || !impl_params
                .iter()
                .all(Self::overload_impl_consistency_supported)
            || !Self::overload_impl_consistency_supported(overload_ret.as_ref())
            || !Self::overload_impl_consistency_supported(impl_ret.as_ref())
        {
            return false;
        }
        if overload_params.len() != impl_params.len() {
            return true;
        }
        for (overload_param, impl_param) in overload_params.iter().zip(impl_params.iter()) {
            if !assignable::is_assignable(
                overload_param,
                impl_param,
                &self.subst,
                &self.hierarchy,
            ) {
                return true;
            }
        }
        !assignable::is_assignable(
            overload_ret.as_ref(),
            impl_ret.as_ref(),
            &self.subst,
            &self.hierarchy,
        )
    }

    /// Validate @overload function definitions.
    /// Rules:
    /// - At least 2 @overload signatures required
    /// - A non-@overload implementation must follow (unless in Protocol/ABC with @abstractmethod)
    /// - @final should only appear on implementation, not overload signatures
    /// - @override should only appear on implementation, not overload signatures
    pub(super) fn validate_overloads(&mut self, stmts: &[Stmt], check_single_overload: bool) {
        // Collect overload info: name -> (count, has_impl, first_span, all_abstractmethod)
        let mut overload_counts: HashMap<String, (usize, bool, Span, bool)> = HashMap::new();
        // Track all @overload stmt spans and inner FunDef spans per name (for multi-line errors)
        let mut overload_spans: HashMap<String, Vec<Span>> = HashMap::new();
        let mut overload_stmt_spans: HashMap<String, Vec<Span>> = HashMap::new();
        let mut overload_def_spans: HashMap<String, Vec<Span>> = HashMap::new();
        let mut overload_flavors: HashMap<String, Vec<OverloadFlavor>> = HashMap::new();
        let mut impl_stmt_spans: HashMap<String, Vec<Span>> = HashMap::new();
        let mut impl_def_spans: HashMap<String, Vec<Span>> = HashMap::new();
        let mut impl_flavors: HashMap<String, Vec<OverloadFlavor>> = HashMap::new();
        let mut impl_decl_types: HashMap<String, Type> = HashMap::new();
        let mut overload_consistency_supported: HashMap<String, bool> = HashMap::new();
        let mut impl_consistency_supported: HashMap<String, bool> = HashMap::new();
        // Track bare FunDefs that appeared but were NOT matched as implementations.
        // These may be parser artifacts from orphan @overload decorators.
        let mut unmatched_bare_funs: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // Track function names where @final or @override appeared on any @overload sig.
        // Used to mark all overloads in the group as having a misplaced decorator.
        let mut final_tainted: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut override_tainted: std::collections::HashSet<String> =
            std::collections::HashSet::new();

        for stmt in stmts {
            let (is_overload, inner_stmt, decorators_opt) = match &stmt.kind {
                StmtKind::Decorated { decorators, inner } => {
                    let has_overload = decorators
                        .iter()
                        .any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "overload"));
                    (has_overload, Some(inner.as_ref()), Some(decorators))
                }
                _ => (false, None, None),
            };

            if is_overload {
                if let Some(decorators) = decorators_opt {
                    let has_final = decorators
                        .iter()
                        .any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "final"));
                    let has_override = decorators
                        .iter()
                        .any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "override"));

                    let fun_name = inner_stmt.and_then(|s| {
                        if let StmtKind::FunDef(fun) = &s.kind {
                            Some(fun.name.as_str())
                        } else {
                            None
                        }
                    });
                    let is_first_overload = fun_name
                        .map(|n| !overload_counts.contains_key(n))
                        .unwrap_or(false);

                    if has_final {
                        if let Some(n) = fun_name {
                            final_tainted.insert(n.to_string());
                        }
                        for dec in decorators {
                            let is_final_dec =
                                matches!(&dec.kind, ExprKind::Ident(n) if n == "final");
                            let is_overload_dec =
                                matches!(&dec.kind, ExprKind::Ident(n) if n == "overload");
                            if is_final_dec || (is_overload_dec && is_first_overload) {
                                self.errors.push(TypeError::other(
                                    "@final should be applied to the overload implementation, not an @overload signature".to_string(),
                                    dec.span,
                                ));
                            }
                        }
                        if let Some(inner) = inner_stmt {
                            if let StmtKind::FunDef(_) = &inner.kind {
                                self.errors.push(TypeError::other(
                                    "@final should be applied to the overload implementation, not an @overload signature".to_string(),
                                    inner.span,
                                ));
                            }
                        }
                    }

                    if has_override {
                        if let Some(n) = fun_name {
                            override_tainted.insert(n.to_string());
                        }
                        for dec in decorators {
                            let is_override_dec =
                                matches!(&dec.kind, ExprKind::Ident(n) if n == "override");
                            let is_overload_dec =
                                matches!(&dec.kind, ExprKind::Ident(n) if n == "overload");
                            if is_override_dec || (is_overload_dec && is_first_overload) {
                                self.errors.push(TypeError::other(
                                    "@override should be applied to the overload implementation, not an @overload signature".to_string(),
                                    dec.span,
                                ));
                            }
                        }
                        if let Some(inner) = inner_stmt {
                            if let StmtKind::FunDef(_) = &inner.kind {
                                self.errors.push(TypeError::other(
                                    "@override should be applied to the overload implementation, not an @overload signature".to_string(),
                                    inner.span,
                                ));
                            }
                        }
                    }

                    if !has_final && !has_override {
                        if let Some(n) = fun_name {
                            if let Some(inner) = inner_stmt {
                                if let StmtKind::FunDef(_) = &inner.kind {
                                    if final_tainted.contains(n) {
                                        self.errors.push(TypeError::other(
                                            "@final should be applied to the overload implementation, not an @overload signature".to_string(),
                                            inner.span,
                                        ));
                                    }
                                    if override_tainted.contains(n) {
                                        self.errors.push(TypeError::other(
                                            "@override should be applied to the overload implementation, not an @overload signature".to_string(),
                                            inner.span,
                                        ));
                                    }
                                }
                            }
                        }
                    }

                    let has_abstractmethod = decorators
                        .iter()
                        .any(|d| matches!(&d.kind, ExprKind::Ident(n) if n == "abstractmethod"));

                    if let Some(inner) = inner_stmt {
                        if let StmtKind::FunDef(fun) = &inner.kind {
                            let supported = !fun.is_async
                                && decorators.iter().all(|d| {
                                    matches!(&d.kind, ExprKind::Ident(n) if n == "overload")
                                });
                            overload_consistency_supported
                                .entry(fun.name.clone())
                                .and_modify(|ok| *ok &= supported)
                                .or_insert(supported);
                            let entry = overload_counts
                                .entry(fun.name.clone())
                                .or_insert((0, false, stmt.span, true));
                            entry.0 += 1;
                            if !has_abstractmethod {
                                entry.3 = false;
                            }
                            let spans = overload_spans.entry(fun.name.clone()).or_default();
                            spans.push(stmt.span);
                            spans.push(inner.span);
                            overload_stmt_spans
                                .entry(fun.name.clone())
                                .or_default()
                                .push(stmt.span);
                            overload_def_spans
                                .entry(fun.name.clone())
                                .or_default()
                                .push(inner.span);
                            overload_flavors
                                .entry(fun.name.clone())
                                .or_default()
                                .push(overload_flavor(decorators));
                        }
                    }
                }
            } else if let StmtKind::FunDef(fun) = &stmt.kind {
                if let Some(entry) = overload_counts.get_mut(&fun.name) {
                    entry.1 = true;
                    impl_consistency_supported.insert(fun.name.clone(), !fun.is_async);
                    impl_decl_types.insert(fun.name.clone(), self.module_function_type(fun));
                    impl_def_spans.entry(fun.name.clone()).or_default().push(fun.span);
                    impl_flavors
                        .entry(fun.name.clone())
                        .or_default()
                        .push(OverloadFlavor::Plain);
                } else {
                    unmatched_bare_funs.insert(fun.name.clone());
                }
            } else if let StmtKind::Decorated { decorators, inner } = &stmt.kind {
                if let StmtKind::FunDef(fun) = &inner.kind {
                    if let Some(entry) = overload_counts.get_mut(&fun.name) {
                        entry.1 = true;
                        let supported = !fun.is_async
                            && decorators.iter().all(|d| {
                                !matches!(&d.kind, ExprKind::Ident(n) if n != "staticmethod" && n != "classmethod")
                            });
                        impl_consistency_supported.insert(fun.name.clone(), supported);
                        impl_decl_types.insert(fun.name.clone(), self.module_function_type(fun));
                        impl_stmt_spans.entry(fun.name.clone()).or_default().push(stmt.span);
                        impl_def_spans.entry(fun.name.clone()).or_default().push(fun.span);
                        impl_flavors
                            .entry(fun.name.clone())
                            .or_default()
                            .push(overload_flavor(decorators));
                    }
                }
            }

            if let StmtKind::ClassDef(class) = &stmt.kind {
                if !is_protocol_class(class) {
                    self.validate_overloads(&class.body, false);
                }
            }
            if let StmtKind::Decorated { inner, .. } = &stmt.kind {
                if let StmtKind::ClassDef(class) = &inner.kind {
                    if !is_protocol_class(class) {
                        self.validate_overloads(&class.body, false);
                    }
                }
            }
        }

        for (name, (count, has_impl, _span, all_abstract)) in &overload_counts {
            let spans = overload_spans.get(name).map(|v| v.as_slice()).unwrap_or(&[]);

            if check_single_overload && *count == 1 && !all_abstract {
                let msg = format!("'{}': At least two overloads must be present", name);
                for sp in spans.iter().take(2) {
                    self.errors.push(TypeError::other(msg.clone(), *sp));
                }
            }

            if *count >= 2 && !has_impl && !all_abstract {
                let msg = format!("'{}' has @overload signatures but no implementation", name);
                for sp in spans.iter().take(2) {
                    self.errors.push(TypeError::other(msg.clone(), *sp));
                }
            }

            if *count >= 2
                && *has_impl
                && overload_consistency_supported.get(name).copied().unwrap_or(false)
                && impl_consistency_supported.get(name).copied().unwrap_or(false)
                && self
                    .overload_meta
                    .get(name)
                    .is_some_and(|metas| {
                        metas.len() == *count
                            && metas
                                .iter()
                                .all(Self::overload_impl_consistency_meta_supported)
                    })
                && self
                    .function_meta
                    .get(name)
                    .is_some_and(Self::overload_impl_consistency_meta_supported)
                && let (Some(overloads), Some(impl_ty)) =
                    (self.overloads.get(name), impl_decl_types.get(name))
            {
                let impl_span = impl_def_spans
                    .get(name)
                    .and_then(|spans| spans.first())
                    .copied();
                let overload_spans = overload_def_spans.get(name);
                for (idx, overload_ty) in overloads.iter().enumerate() {
                    if self.overload_signature_inconsistent_with_impl(overload_ty, impl_ty) {
                        let msg =
                            format!("overload '{}' is inconsistent with implementation", name);
                        if let Some(span) = overload_spans
                            .and_then(|spans| spans.get(idx))
                            .copied()
                        {
                            self.errors.push(TypeError::other(msg.clone(), span));
                        }
                        if let Some(span) = impl_span {
                            self.errors.push(TypeError::other(msg.clone(), span));
                        }
                    }
                }
            }

            if let Some(flavors) = overload_flavors.get(name) {
                let first = flavors.first().copied().unwrap_or(OverloadFlavor::Plain);
                let overload_inconsistent = flavors.iter().any(|flavor| *flavor != first);
                let impl_inconsistent = impl_flavors
                    .get(name)
                    .is_some_and(|flavors| flavors.iter().any(|flavor| *flavor != first));
                if overload_inconsistent || impl_inconsistent {
                    for sp in overload_stmt_spans.get(name).into_iter().flatten().take(1) {
                        self.errors.push(TypeError::other(
                            format!(
                                "overload '{}': inconsistent use of @staticmethod/@classmethod",
                                name
                            ),
                            *sp,
                        ));
                    }
                    for sp in overload_def_spans.get(name).into_iter().flatten() {
                        self.errors.push(TypeError::other(
                            format!(
                                "overload '{}': inconsistent use of @staticmethod/@classmethod",
                                name
                            ),
                            *sp,
                        ));
                    }
                    for sp in impl_stmt_spans.get(name).into_iter().flatten() {
                        self.errors.push(TypeError::other(
                            format!(
                                "overload '{}': inconsistent use of @staticmethod/@classmethod",
                                name
                            ),
                            *sp,
                        ));
                    }
                    for sp in impl_def_spans.get(name).into_iter().flatten() {
                        self.errors.push(TypeError::other(
                            format!(
                                "overload '{}': inconsistent use of @staticmethod/@classmethod",
                                name
                            ),
                            *sp,
                        ));
                    }
                }
            }
        }

        let _ = unmatched_bare_funs;
    }
}
