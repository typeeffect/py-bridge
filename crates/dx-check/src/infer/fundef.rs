use super::*;

impl Checker {
    fn collect_pattern_names(pattern: &Pattern, out: &mut HashSet<String>) {
        match pattern {
            Pattern::Name(name, _) => {
                out.insert(name.clone());
            }
            Pattern::Tuple(items, _) => {
                for item in items {
                    Self::collect_pattern_names(item, out);
                }
            }
            Pattern::Star(Some(name), _) => {
                out.insert(name.clone());
            }
            Pattern::Star(None, _) | Pattern::Wildcard(_) => {}
        }
    }

    fn collect_function_local_names(stmts: &[Stmt], out: &mut HashSet<String>) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Assign { target, .. } => Self::collect_pattern_names(target, out),
                StmtKind::For { target, body, else_body, .. } => {
                    Self::collect_pattern_names(target, out);
                    Self::collect_function_local_names(body, out);
                    if let Some(body) = else_body {
                        Self::collect_function_local_names(body, out);
                    }
                }
                StmtKind::With { name, body, .. } => {
                    if let Some(pattern) = name {
                        Self::collect_pattern_names(pattern, out);
                    }
                    Self::collect_function_local_names(body, out);
                }
                StmtKind::If { branches, else_body } => {
                    for (_, body) in branches {
                        Self::collect_function_local_names(body, out);
                    }
                    if let Some(body) = else_body {
                        Self::collect_function_local_names(body, out);
                    }
                }
                StmtKind::While { body, else_body, .. } => {
                    Self::collect_function_local_names(body, out);
                    if let Some(body) = else_body {
                        Self::collect_function_local_names(body, out);
                    }
                }
                StmtKind::Try {
                    try_body,
                    except_handlers,
                    else_body,
                    finally_body,
                } => {
                    Self::collect_function_local_names(try_body, out);
                    for handler in except_handlers {
                        if let Some(name) = &handler.name {
                            out.insert(name.clone());
                        }
                        Self::collect_function_local_names(&handler.body, out);
                    }
                    if let Some(body) = else_body {
                        Self::collect_function_local_names(body, out);
                    }
                    if let Some(body) = finally_body {
                        Self::collect_function_local_names(body, out);
                    }
                }
                StmtKind::Match { arms, .. } => {
                    for arm in arms {
                        Self::collect_function_local_names(&arm.body, out);
                    }
                }
                StmtKind::Import(import) => match &import.kind {
                    uir::ImportKind::Module { path, alias } => {
                        if let Some(name) = alias.clone().or_else(|| path.last().cloned()) {
                            out.insert(name);
                        }
                    }
                    uir::ImportKind::From { names, .. } => {
                        for (name, alias) in names {
                            out.insert(alias.clone().unwrap_or_else(|| (*name).clone()));
                        }
                    }
                    uir::ImportKind::Star { .. } => {}
                },
                StmtKind::Decorated { inner, .. } => {
                    Self::collect_function_local_names(std::slice::from_ref(inner), out);
                }
                StmtKind::FunDef(_)
                | StmtKind::ClassDef(_)
                | StmtKind::EffectDef(_)
                | StmtKind::TypeClassDef(_)
                | StmtKind::InstanceDef(_)
                | StmtKind::AnnReassign { .. }
                | StmtKind::Reassign { .. }
                | StmtKind::Return(_)
                | StmtKind::Expr(_)
                | StmtKind::Pass
                | StmtKind::Break
                | StmtKind::Continue
                | StmtKind::Rewrite(_)
                | StmtKind::ComptimeIf { .. }
                | StmtKind::Raise { .. }
                | StmtKind::Global(_)
                | StmtKind::Nonlocal(_)
                | StmtKind::Delete(_)
                | StmtKind::Assert { .. } => {}
            }
        }
    }

    fn generator_contract_from_return_annot(&mut self, annot: Option<&TypeAnnot>) -> Option<GeneratorContract> {
        let annot = annot?;
        match &annot.kind {
            TypeAnnotKind::Subscript { name, args } if name == "Generator" && args.len() == 3 => Some(GeneratorContract::Sync {
                yield_ty: self.resolve_type_annot_reporting(&args[0]),
                send_ty: self.resolve_type_annot_reporting(&args[1]),
                return_ty: self.resolve_type_annot_reporting(&args[2]),
            }),
            TypeAnnotKind::Subscript { name, args } if name == "Iterator" || name == "Iterable" => {
                if args.len() == 1 {
                    Some(GeneratorContract::Sync {
                        yield_ty: self.resolve_type_annot_reporting(&args[0]),
                        send_ty: Type::None,
                        return_ty: Type::None,
                    })
                } else {
                    None
                }
            }
            TypeAnnotKind::Subscript { name, args } if name == "AsyncGenerator" && args.len() == 2 => Some(GeneratorContract::Async {
                yield_ty: self.resolve_type_annot_reporting(&args[0]),
                send_ty: self.resolve_type_annot_reporting(&args[1]),
            }),
            TypeAnnotKind::Subscript { name, args } if name == "AsyncIterator" || name == "AsyncIterable" => {
                if args.len() == 1 {
                    Some(GeneratorContract::Async {
                        yield_ty: self.resolve_type_annot_reporting(&args[0]),
                        send_ty: Type::None,
                    })
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn check_generator_body_against_contract(
        &mut self,
        stmts: &[Stmt],
        _fun_span: Span,
        contract: Option<&GeneratorContract>,
        invalid_non_generator: bool,
        saw_yield: &mut bool,
        saw_value_return: &mut bool,
    ) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Return(Some(expr)) => {
                    if let Some(GeneratorContract::Sync { return_ty, .. }) = contract {
                        *saw_value_return = true;
                        let expr_ty = self.infer_expr(expr).unwrap_or(Type::Unknown);
                        if !assignable::is_assignable(&expr_ty, return_ty, &self.subst, &self.hierarchy) {
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(return_ty),
                                self.subst.display_type(&expr_ty),
                                stmt.span,
                            ));
                        }
                    } else if contract.is_some() {
                        let expr_ty = self.infer_expr(expr).unwrap_or(Type::Unknown);
                        if expr_ty != Type::None {
                            self.errors.push(TypeError::other("No return value expected", stmt.span));
                        }
                    }
                }
                StmtKind::Return(None) => {}
                StmtKind::Expr(expr) => {
                    self.check_generator_expr_against_contract(expr, contract, invalid_non_generator, saw_yield);
                }
                StmtKind::If { branches, else_body } => {
                    for (_, body) in branches {
                        self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                    if let Some(body) = else_body {
                        self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                }
                StmtKind::While { body, else_body, .. } => {
                    self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    if let Some(body) = else_body {
                        self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                }
                StmtKind::For { body, else_body, .. } => {
                    self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    if let Some(body) = else_body {
                        self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                }
                StmtKind::With { body, .. } => {
                    self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                }
                StmtKind::Try { try_body, except_handlers, else_body, finally_body } => {
                    self.check_generator_body_against_contract(try_body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    for handler in except_handlers {
                        self.check_generator_body_against_contract(&handler.body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                    if let Some(body) = else_body {
                        self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                    if let Some(body) = finally_body {
                        self.check_generator_body_against_contract(body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                }
                StmtKind::Match { arms, .. } => {
                    for arm in arms {
                        self.check_generator_body_against_contract(&arm.body, _fun_span, contract, invalid_non_generator, saw_yield, saw_value_return);
                    }
                }
                _ => {}
            }
        }
    }

    fn check_generator_expr_against_contract(
        &mut self,
        expr: &Expr,
        contract: Option<&GeneratorContract>,
        invalid_non_generator: bool,
        saw_yield: &mut bool,
    ) {
        match &expr.kind {
            ExprKind::Yield(inner) => {
                *saw_yield = true;
                let yielded_ty = inner
                    .as_deref()
                    .map(|e| self.infer_expr(e).unwrap_or(Type::Unknown))
                    .unwrap_or(Type::None);
                match contract {
                    Some(GeneratorContract::Sync { yield_ty, .. }) | Some(GeneratorContract::Async { yield_ty, .. }) => {
                        if !assignable::is_assignable(&yielded_ty, yield_ty, &self.subst, &self.hierarchy) {
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(yield_ty),
                                self.subst.display_type(&yielded_ty),
                                expr.span,
                            ));
                        }
                    }
                    None if invalid_non_generator => {
                        self.errors.push(TypeError::other("yield is not valid in a non-generator function", expr.span));
                    }
                    None => {}
                }
            }
            ExprKind::YieldFrom(inner) => {
                *saw_yield = true;
                let source_ty = self.infer_expr(inner).unwrap_or(Type::Unknown);
                match contract {
                    Some(GeneratorContract::Sync { yield_ty, send_ty, .. }) => {
                        let (source_elem, source_send_ty) = self.generator_source_types(inner, &source_ty);
                        if !assignable::is_assignable(&source_elem, yield_ty, &self.subst, &self.hierarchy) {
                            self.errors.push(TypeError::other("incompatible generator type", expr.span));
                        }
                        if let Some(actual_send_ty) = source_send_ty {
                            if !assignable::is_assignable(send_ty, &actual_send_ty, &self.subst, &self.hierarchy) {
                                self.errors.push(TypeError::other("incompatible send type", expr.span));
                            }
                        }
                    }
                    Some(GeneratorContract::Async { .. }) => {}
                    None if invalid_non_generator => {
                        self.errors.push(TypeError::other("yield is not valid in a non-generator function", expr.span));
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn generator_source_types(&mut self, expr: &Expr, source_ty: &Type) -> (Type, Option<Type>) {
        if let Some((yield_ty, send_ty)) = self.generator_source_types_from_type(source_ty) {
            return (yield_ty, Some(send_ty));
        }
        if let ExprKind::Call { func, .. } = &expr.kind
            && let ExprKind::Ident(name) = &func.kind
            && let Some(meta) = self.function_meta.get(name)
            && let Some(generator_sig) = &meta.generator_sig
        {
            match generator_sig {
                GeneratorSigMeta::Sync { yield_ty, send_ty, .. } => {
                    return (yield_ty.clone(), Some(send_ty.clone()));
                }
                GeneratorSigMeta::Async { yield_ty, .. } => {
                    return (yield_ty.clone(), None);
                }
            }
        }
        (self.element_type(source_ty), None)
    }

    fn generator_source_types_from_type(&self, source_ty: &Type) -> Option<(Type, Type)> {
        let Type::Record { name, fields } = self.subst.resolve_type(source_ty) else {
            return None;
        };
        if name != "Generator" {
            return None;
        }
        let Type::Tuple(args) = fields.iter().find(|(n, _)| n == "__type_args__").map(|(_, t)| t)? else {
            return None;
        };
        if args.len() < 2 {
            return None;
        }
        Some((args[0].clone(), args[1].clone()))
    }

    fn body_contains_yield(stmts: &[Stmt]) -> bool {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Expr(expr) if Self::expr_contains_yield(expr) => return true,
                StmtKind::If { branches, else_body } => {
                    if branches.iter().any(|(_, body)| Self::body_contains_yield(body))
                        || else_body.as_ref().is_some_and(|body| Self::body_contains_yield(body))
                    {
                        return true;
                    }
                }
                StmtKind::While { body, else_body, .. } => {
                    if Self::body_contains_yield(body)
                        || else_body.as_ref().is_some_and(|body| Self::body_contains_yield(body))
                    {
                        return true;
                    }
                }
                StmtKind::For { body, else_body, .. } => {
                    if Self::body_contains_yield(body)
                        || else_body.as_ref().is_some_and(|body| Self::body_contains_yield(body))
                    {
                        return true;
                    }
                }
                StmtKind::With { body, .. } => {
                    if Self::body_contains_yield(body) {
                        return true;
                    }
                }
                StmtKind::Try { try_body, except_handlers, else_body, finally_body } => {
                    if Self::body_contains_yield(try_body)
                        || except_handlers.iter().any(|h| Self::body_contains_yield(&h.body))
                        || else_body.as_ref().is_some_and(|body| Self::body_contains_yield(body))
                        || finally_body.as_ref().is_some_and(|body| Self::body_contains_yield(body))
                    {
                        return true;
                    }
                }
                StmtKind::Match { arms, .. } => {
                    if arms.iter().any(|arm| Self::body_contains_yield(&arm.body)) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn expr_contains_yield(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Yield(_) | ExprKind::YieldFrom(_) => true,
            ExprKind::Tuple(items) | ExprKind::List(items) => items.iter().any(Self::expr_contains_yield),
            ExprKind::Call { func, args, kwargs } => {
                Self::expr_contains_yield(func)
                    || args.iter().any(Self::expr_contains_yield)
                    || kwargs.iter().any(|(_, value)| Self::expr_contains_yield(value))
            }
            ExprKind::Member { obj, .. } => Self::expr_contains_yield(obj),
            ExprKind::Starred(obj) | ExprKind::Await(obj) | ExprKind::Resume(obj) => {
                Self::expr_contains_yield(obj)
            }
            ExprKind::Index { obj, index } => {
                Self::expr_contains_yield(obj) || Self::expr_contains_yield(index)
            }
            ExprKind::UnaryOp { operand, .. } => Self::expr_contains_yield(operand),
            ExprKind::BinOp { left, right, .. } => Self::expr_contains_yield(left) || Self::expr_contains_yield(right),
            _ => false,
        }
    }

    fn stmt_definitely_returns_value(stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Return(Some(_)) => true,
            StmtKind::If { branches, else_body } => {
                !branches.is_empty()
                    && branches.iter().all(|(_, body)| Self::body_definitely_returns_value(body))
                    && else_body.as_ref().is_some_and(|body| Self::body_definitely_returns_value(body))
            }
            StmtKind::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|arm| Self::body_definitely_returns_value(&arm.body))
            }
            StmtKind::Try { try_body, except_handlers, else_body, finally_body } => {
                if finally_body.as_ref().is_some_and(|body| Self::body_definitely_returns_value(body)) {
                    return true;
                }
                if except_handlers.is_empty() {
                    return false;
                }
                let try_returns = Self::body_definitely_returns_value(try_body);
                let except_returns = except_handlers.iter().all(|handler| Self::body_definitely_returns_value(&handler.body));
                let else_returns = else_body.as_ref().is_none_or(|body| Self::body_definitely_returns_value(body));
                try_returns && except_returns && else_returns
            }
            _ => false,
        }
    }

    fn body_definitely_returns_value(stmts: &[Stmt]) -> bool {
        for stmt in stmts {
            if Self::stmt_definitely_returns_value(stmt) {
                return true;
            }
        }
        false
    }

    fn stmt_definitely_terminates(stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Return(_) | StmtKind::Raise { .. } => true,
            StmtKind::If { branches, else_body } => {
                !branches.is_empty()
                    && branches.iter().all(|(_, body)| Self::body_definitely_terminates(body))
                    && else_body
                        .as_ref()
                        .is_some_and(|body| Self::body_definitely_terminates(body))
            }
            StmtKind::Match { arms, .. } => {
                !arms.is_empty()
                    && arms
                        .iter()
                        .all(|arm| Self::body_definitely_terminates(&arm.body))
            }
            StmtKind::Try {
                try_body,
                except_handlers,
                else_body,
                finally_body,
            } => {
                if finally_body
                    .as_ref()
                    .is_some_and(|body| Self::body_definitely_terminates(body))
                {
                    return true;
                }
                if except_handlers.is_empty() {
                    return false;
                }
                let try_terminates = Self::body_definitely_terminates(try_body);
                let except_terminates = except_handlers
                    .iter()
                    .all(|handler| Self::body_definitely_terminates(&handler.body));
                let else_terminates = else_body
                    .as_ref()
                    .is_none_or(|body| Self::body_definitely_terminates(body));
                try_terminates && except_terminates && else_terminates
            }
            _ => false,
        }
    }

    pub(super) fn body_definitely_terminates(stmts: &[Stmt]) -> bool {
        for stmt in stmts {
            if Self::stmt_definitely_terminates(stmt) {
                return true;
            }
        }
        false
    }

    fn annot_definitely_non_generator(annot: Option<&TypeAnnot>) -> bool {
        match annot.map(|a| &a.kind) {
            Some(TypeAnnotKind::Named(name)) => matches!(
                name.as_str(),
                "int" | "float" | "complex" | "bool" | "str" | "bytes" | "None" | "NoneType"
            ),
            _ => false,
        }
    }

    fn is_historical_positional_only_name(name: &str) -> bool {
        name.starts_with("__") && !name.ends_with("__")
    }

    fn nominal_invariant_return_mismatch(&self, value: &Type, target: &Type) -> bool {
        let Some((target_name, target_args)) = self.record_type_args(target) else {
            return false;
        };
        let Some((value_name, value_args)) = self.record_type_args(value) else {
            return false;
        };
        if target_name != value_name {
            return false;
        }
        let Some(class_info) = self.class_infos.get(&target_name) else {
            return false;
        };
        if class_info.is_protocol {
            return false;
        }
        let variances: Vec<Variance> = self
            .class_type_param_variance
            .get(&target_name)
            .cloned()
            .unwrap_or_else(|| class_info.type_params.iter().map(|tp| tp.variance).collect());
        if variances.len() != class_info.type_params.len() {
            return false;
        }
        let target_map = self.specialization_type_arg_map(class_info, &target_args);
        let value_map = self.specialization_type_arg_map(class_info, &value_args);
        for (tp, variance) in class_info.type_params.iter().zip(variances.iter()) {
            if matches!(tp.kind, TypeVarKind::TypeVarTuple) {
                continue;
            }
            if !matches!(variance, Variance::Invariant | Variance::Inferred) {
                continue;
            }
            let Some(value_arg) = value_map.get(&tp.id) else {
                return false;
            };
            let Some(target_arg) = target_map.get(&tp.id) else {
                return false;
            };
            let value_arg = Self::normalize_variadic_type_param_binding(value_arg);
            let target_arg = Self::normalize_variadic_type_param_binding(target_arg);
            let value_resolved = self.subst.resolve_type(&value_arg);
            let target_resolved = self.subst.resolve_type(&target_arg);
            match (&value_resolved, &target_resolved) {
                (Type::Var(left), Type::Var(right)) if left == right => continue,
                (Type::Var(_), _) | (_, Type::Var(_)) => return true,
                _ => {}
            }
            if !self.is_annotation_assignable_strict(&value_arg, &target_arg)
                || !self.is_annotation_assignable_strict(&target_arg, &value_arg)
            {
                return true;
            }
        }
        false
    }

    pub(super) fn check_fundef(&mut self, fun: &FunDef) -> Result<(), TypeError> {
        let (is_static_method, is_classmethod, is_metaclass_method) =
            self.current_method_self_context(fun);
        let allow_self_in_signature = self.current_class_name.is_some()
            && !is_static_method
            && !is_metaclass_method;
        let class_generic_names = self.current_class_generic_names();
        let explicit_fun_typeparam_names: HashSet<String> = fun
            .type_params
            .iter()
            .map(|tp| tp.trim_start_matches('*').trim_start_matches('*').to_string())
            .chain(fun.type_param_annots.iter().filter_map(|annot| match &annot.kind {
                TypeAnnotKind::Named(name) => Some(
                    name.trim_start_matches('*')
                        .trim_start_matches('*')
                        .to_string(),
                ),
                TypeAnnotKind::Subscript { name, args }
                    if name == "__TypeParam" && !args.is_empty() =>
                {
                    match &args[0].kind {
                        TypeAnnotKind::Named(name) => Some(
                            name.trim_start_matches('*')
                                .trim_start_matches('*')
                                .to_string(),
                        ),
                        _ => None,
                    }
                }
                _ => None,
            }))
            .collect();
        if self.current_class_name.is_some() {
            for annot in &fun.type_param_annots {
                let type_param_name = match &annot.kind {
                    TypeAnnotKind::Named(name) => name
                        .trim_start_matches('*')
                        .trim_start_matches('*')
                        .to_string(),
                    TypeAnnotKind::Subscript { name, args } if name == "__TypeParam" && !args.is_empty() => {
                        match &args[0].kind {
                            TypeAnnotKind::Named(name) => name
                                .trim_start_matches('*')
                                .trim_start_matches('*')
                                .to_string(),
                            _ => continue,
                        }
                    }
                    _ => continue,
                };
                if class_generic_names.contains(&type_param_name) {
                    self.errors.push(TypeError::other(
                        format!(
                            "type parameter '{}' is already in scope from the enclosing class",
                            type_param_name
                        ),
                        annot.span,
                    ));
                }
            }
        }
        let mut allowed_signature_typevars = if explicit_fun_typeparam_names.is_empty() {
            self.module_type_var_names.clone()
        } else {
            HashSet::new()
        };
        allowed_signature_typevars.extend(class_generic_names.iter().cloned());
        allowed_signature_typevars.extend(explicit_fun_typeparam_names.iter().cloned());
        let mut forbidden_signature_typevars = self.current_forbidden_generic_names();
        for allowed in &allowed_signature_typevars {
            forbidden_signature_typevars.remove(allowed);
        }
        for forbidden in &forbidden_signature_typevars {
            allowed_signature_typevars.remove(forbidden);
        }
        for param in &fun.params {
            if let Some(annot) = &param.type_annot {
                self.validate_annotation_expr_form(annot);
                self.validate_runtime_annotation_visibility(annot);
                self.validate_self_usage_in_annot(annot, allow_self_in_signature);
                self.validate_typevar_scope_in_annot(
                    annot,
                    &allowed_signature_typevars,
                    &forbidden_signature_typevars,
                );
            }
        }
        if let Some(rt) = &fun.return_type {
            self.validate_annotation_expr_form(rt);
            self.validate_runtime_annotation_visibility(rt);
            self.validate_self_usage_in_annot(rt, allow_self_in_signature);
            self.validate_typevar_scope_in_annot(
                rt,
                &allowed_signature_typevars,
                &forbidden_signature_typevars,
            );
        }
        if allow_self_in_signature
            && fun.params.first().is_some_and(|param| {
                matches!(param.name.as_str(), "self" | "cls")
                    && param
                        .type_annot
                        .as_ref()
                        .is_some_and(|annot| !Self::annot_is_self_binding_type(
                            annot,
                            self.current_class_name.as_deref().unwrap_or(""),
                        ))
            })
            && (fun.params.iter().any(|param| param.type_annot.as_ref().is_some_and(Self::annot_contains_self))
                || fun.return_type.as_ref().is_some_and(Self::annot_contains_self))
        {
            if let Some(annot) = fun.params.first().and_then(|param| param.type_annot.as_ref()) {
                self.errors.push(TypeError::other(
                    "Self is not valid when the self/cls parameter is explicitly annotated with a different type",
                    annot.span,
                ));
            }
        }
        for param in &fun.params {
            if let Some(annot) = &param.type_annot {
                if Self::annot_contains_final(annot) {
                    self.errors.push(TypeError::other(
                        format!("Final cannot be used in function parameter type (parameter '{}')", param.name),
                        fun.span,
                    ));
                }
                if Self::annot_contains_classvar(annot) {
                    self.errors.push(TypeError::other(
                        format!("ClassVar cannot be used in function parameter type (parameter '{}')", param.name),
                        fun.span,
                    ));
                }
                if Self::annot_contains_required_notrequired(annot) {
                    self.errors.push(TypeError::other(
                        "Required and NotRequired are only allowed in TypedDict item annotations",
                        annot.span,
                    ));
                }
            }
        }

        if !fun.uses_positional_only_syntax {
            let mut saw_keyword_capable = false;
            for (idx, param) in fun.params.iter().enumerate() {
                if idx == 0
                    && self.current_class_name.is_some()
                    && matches!(param.name.as_str(), "self" | "cls")
                {
                    continue;
                }
                let historical = Self::is_historical_positional_only_name(&param.name);
                if historical && saw_keyword_capable {
                    self.errors.push(TypeError::other(
                        "historical positional-only parameter cannot appear after a parameter that accepts keyword arguments",
                        param.span,
                    ));
                }
                if !historical
                    && matches!(param.kind, uir::ParamKind::Positional | uir::ParamKind::KeywordOnly)
                {
                    saw_keyword_capable = true;
                } else if historical && matches!(param.kind, uir::ParamKind::KeywordOnly) {
                    saw_keyword_capable = true;
                }
            }
        }

        self.check_kwargs_unpack_param_rules(fun);

        if let Some(rt) = &fun.return_type {
            if Self::annot_contains_classvar(rt) {
                self.errors.push(TypeError::other(
                    "ClassVar cannot be used in function return type",
                    fun.span,
                ));
            }
            if Self::annot_contains_required_notrequired(rt) {
                self.errors.push(TypeError::other(
                    "Required and NotRequired are only allowed in TypedDict item annotations",
                    rt.span,
                ));
            }
        }

        let param_types: Vec<Type> = fun
            .params
            .iter()
            .map(|p| {
                if let Some(annot) = &p.type_annot {
                    self.resolve_type_annot_reporting(annot)
                } else {
                    Type::Unknown
                }
            })
            .collect();
        let ret_annot = if let Some(rt) = &fun.return_type {
            Some(self.resolve_type_annot_reporting(rt))
        } else {
            None
        };
        if let Some(ret_ty) = ret_annot.as_ref() {
            self.validate_type_predicate_signature(
                fun,
                ret_ty,
                is_static_method,
                is_classmethod,
            );
        }

        let saved_in_class_body = self.in_class_body;
        let saved_in_non_init = self.in_non_init_method;
        let saved_function_depth = self.function_depth;
        if self.in_class_body {
            self.in_non_init_method = fun.name != "__init__";
        }
        self.in_class_body = false;
        self.function_depth += 1;

        self.env.push_scope();
        self.kwargs_unpack_param_scopes.push(HashSet::new());
        self.push_assert_type_flow_sensitive_scope();
        let mut function_local_names = HashSet::new();
        Self::collect_function_local_names(&fun.body, &mut function_local_names);
        self.function_local_name_scopes.push(function_local_names);
        let mut function_generic_names = class_generic_names.clone();
        function_generic_names.extend(explicit_fun_typeparam_names.iter().cloned());
        for param in &fun.params {
            if let Some(annot) = &param.type_annot {
                self.collect_typevar_names_in_annot(
                    annot,
                    &allowed_signature_typevars,
                    &forbidden_signature_typevars,
                    &mut function_generic_names,
                );
            }
        }
        if let Some(rt) = &fun.return_type {
            self.collect_typevar_names_in_annot(
                rt,
                &allowed_signature_typevars,
                &forbidden_signature_typevars,
                &mut function_generic_names,
            );
        }
        self.function_generic_name_scopes.push(function_generic_names);
        let mut paramspec_scope = if saved_function_depth == 0 {
            HashSet::new()
        } else {
            self.paramspec_scopes.last().cloned().unwrap_or_default()
        };
        if let Some(class_name) = &self.current_class_name {
            if let Some(class_info) = self.class_infos.get(class_name) {
                for tp in &class_info.type_params {
                    if matches!(tp.kind, TypeVarKind::ParamSpec) {
                        paramspec_scope.insert(tp.name.clone());
                    }
                }
            }
        }
        for tp in &fun.type_params {
            if let Some(name) = tp.strip_prefix("**") {
                paramspec_scope.insert(name.to_string());
            }
        }
        for param in &fun.params {
            if let Some(annot) = &param.type_annot {
                self.collect_bound_paramspecs_from_annot(annot, &mut paramspec_scope);
            }
        }
        if let Some(rt) = &fun.return_type {
            self.collect_bound_paramspecs_from_annot(rt, &mut paramspec_scope);
        }
        self.paramspec_scopes.push(paramspec_scope);

        let pep695_fun_defs = if fun.type_param_annots.is_empty() {
            Vec::new()
        } else {
            self.pep695_type_param_defs_from_annots(&fun.type_param_annots)
        };
        let mut saved_function_type_vars: Vec<(String, Option<(TypeVarId, TypeVarKind)>)> = Vec::new();
        let mut function_type_var_ids: Vec<TypeVarId> = Vec::new();
        for tp_def in if pep695_fun_defs.is_empty() {
            fun.type_params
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
        } else {
            pep695_fun_defs
        } {
            let prev = self.type_vars.insert(tp_def.name.clone(), (tp_def.id, tp_def.kind));
            saved_function_type_vars.push((tp_def.name.clone(), prev));
            self.type_var_defs.insert(tp_def.id, tp_def.clone());
            self.subst.frozen.insert(tp_def.id);
            function_type_var_ids.push(tp_def.id);
            self.env.bind_type_param(tp_def.name, Type::Var(tp_def.id));
        }
        self.validate_typevartuple_param_list(&fun.type_params, fun.span);
        self.validate_function_paramspec_annotations(fun);
        self.validate_function_typevartuple_annotations(fun);

        for (param, ty) in fun.params.iter().zip(param_types.iter()) {
            self.bind_param_for_function(param, ty);
        }
        if !fun.params.iter().any(|p| p.name == "self") {
            self.env.bind("self".to_string(), Type::Unknown, false);
        }
        if !fun.params.iter().any(|p| p.name == "cls") {
            self.env.bind("cls".to_string(), Type::Unknown, false);
        }

        let self_var = Type::Var(self.fresh.fresh_type_var());
        self.env.bind(fun.name.clone(), self_var.clone(), false);

        let effect = EffectRow::Var(self.fresh.fresh_effect_var());
        let saved_ambient = self.ambient_effect.take();
        self.ambient_effect = Some(effect.clone());
        self.function_return_value_types.push(Vec::new());

        let saved_expected = self.expected_type.take();
        if let Some(ref ra) = ret_annot {
            if !matches!(ra, Type::Unknown | Type::Var(_)) {
                self.expected_type = Some(ra.clone());
            }
        }

        let body_ty = self.infer_block(&fun.body).unwrap_or(Type::Unknown);
        let generator_contract = self.generator_contract_from_return_annot(fun.return_type.as_ref());
        let body_has_yield = Self::body_contains_yield(&fun.body);
        let invalid_non_generator = body_has_yield && generator_contract.is_none() && Self::annot_definitely_non_generator(fun.return_type.as_ref());
        let mut saw_yield = false;
        let mut saw_value_return = false;
        if body_has_yield {
            self.check_generator_body_against_contract(
                &fun.body,
                fun.span,
                generator_contract.as_ref(),
                invalid_non_generator,
                &mut saw_yield,
                &mut saw_value_return,
            );
        }
        if saw_yield && invalid_non_generator {
            self.errors.push(TypeError::other(
                "incompatible return type for generator function",
                fun.span,
            ));
        }
        if let Some(GeneratorContract::Sync { return_ty, .. }) = generator_contract.as_ref() {
            if saw_yield
                && !matches!(return_ty, Type::Unknown | Type::None | Type::Any)
                && (!saw_value_return || !Self::body_definitely_returns_value(&fun.body))
            {
                self.errors.push(TypeError::other("missing return", fun.span));
            }
        }
        if allow_self_in_signature
            && fun.return_type.as_ref().is_some_and(Self::annot_contains_self)
            && let Some(class_name) = self.current_class_name.clone()
        {
            self.report_invalid_self_return_constructors(&fun.body, &class_name);
        }
        let return_value_types = self.function_return_value_types.pop().unwrap_or_default();

        self.expected_type = saved_expected;
        self.ambient_effect = saved_ambient;
        self.in_class_body = saved_in_class_body;
        self.in_non_init_method = saved_in_non_init;
        self.function_depth = saved_function_depth;
        self.kwargs_unpack_param_scopes.pop();
        self.pop_assert_type_flow_sensitive_scope();
        self.paramspec_scopes.pop();
        self.function_generic_name_scopes.pop();
        self.function_local_name_scopes.pop();
        self.env.pop_scope();
        for id in function_type_var_ids {
            self.type_var_defs.remove(&id);
        }
        for (name, prev) in saved_function_type_vars.into_iter().rev() {
            if let Some(prev) = prev {
                self.type_vars.insert(name, prev);
            } else {
                self.type_vars.remove(&name);
            }
        }

        let is_stub_body = fun.body.len() <= 1 && fun.body.iter().all(|s| {
            matches!(s.kind, StmtKind::Pass)
            || matches!(&s.kind, StmtKind::Expr(e) if matches!(e.kind, ExprKind::None))
            || matches!(&s.kind, StmtKind::Expr(e) if matches!(e.kind, ExprKind::Str(_)))
            || matches!(&s.kind, StmtKind::Raise { .. })
        });
        let ret_ty = if let Some(annot) = ret_annot {
            if !is_stub_body {
                let actual_return_types = if return_value_types.is_empty() {
                    vec![(body_ty.clone(), fun.span)]
                } else {
                    return_value_types.clone()
                };
                for (actual_ty, actual_span) in actual_return_types {
                    let actual_resolved_before_unify = self.subst.resolve_type(&actual_ty);
                    let annot_resolved_before_unify = self.subst.resolve_type(&annot);
                    if self.nominal_invariant_return_mismatch(
                        &actual_resolved_before_unify,
                        &annot_resolved_before_unify,
                    ) {
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(&annot_resolved_before_unify),
                            self.subst.display_type(&actual_resolved_before_unify),
                            actual_span,
                        ));
                        continue;
                    }

                    let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                    let _ = u.unify(&actual_ty, &annot, fun.span);

                    let body_resolved = self.subst.resolve_type(&actual_ty);
                    let annot_resolved = self.subst.resolve_type(&annot);
                    let neither_none = body_resolved != Type::None && annot_resolved != Type::None;
                    if neither_none
                        && Self::is_primitive(&body_resolved) && Self::is_primitive(&annot_resolved)
                        && !assignable::is_assignable(&actual_ty, &annot, &self.subst, &self.hierarchy)
                    {
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(&annot_resolved),
                            self.subst.display_type(&body_resolved),
                            fun.span,
                        ));
                    }
                    if annot_resolved == Type::Never
                        && body_resolved == Type::None
                        && !Self::body_definitely_terminates(&fun.body)
                    {
                        self.errors.push(TypeError::other("missing return", fun.span));
                    }
                }
            }
            annot
        } else {
            body_ty
        };

        let fun_type = Type::Fun {
            params: param_types,
            effect,
            ret: Box::new(ret_ty),
        };

        {
            let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
            let _ = u.unify(&self_var, &fun_type, fun.span);
        }

        let callable_params = fun
            .params
            .iter()
            .zip(if let Type::Fun { params, .. } = &fun_type { params.iter() } else { unreachable!() })
            .map(|(param, ty)| CallableParamBinding {
                name: Some(param.name.clone()),
                ty: ty.clone(),
                kind: param.kind,
                has_default: param.default.is_some(),
                paramspec_component: param
                    .type_annot
                    .as_ref()
                    .and_then(|annot| self.paramspec_component_from_annot(annot))
                    .map(|(_, is_args)| is_args),
            })
            .collect::<Vec<_>>();
        let needs_callable_params = callable_params.iter().any(|param| {
            matches!(param.kind, uir::ParamKind::PositionalOnly)
                || param.paramspec_component.is_some()
        });
        if needs_callable_params {
            self.env.bind_with_callable_params(fun.name.clone(), fun_type.clone(), false, callable_params);
        } else {
            self.env.bind(fun.name.clone(), fun_type.clone(), false);
        }
        self.bindings.push((fun.name.clone(), fun_type, fun.span));
        Ok(())
    }

    fn validate_type_predicate_signature(
        &mut self,
        fun: &FunDef,
        ret_ty: &Type,
        is_static_method: bool,
        is_classmethod: bool,
    ) {
        let Some(predicate_ty) = (match self.subst.resolve_type(ret_ty) {
            Type::TypeGuard(inner) | Type::TypeIs(inner) => Some(*inner),
            _ => None,
        }) else {
            return;
        };

        let receiver_offset = usize::from(!is_static_method && self.current_class_name.is_some());
        if fun.params.len() <= receiver_offset {
            self.errors.push(TypeError::other(
                "TypeIs/TypeGuard function must accept at least one narrowed parameter",
                fun.span,
            ));
            return;
        }

        let narrowed_param = &fun.params[receiver_offset];
        let param_ty = narrowed_param
            .type_annot
            .as_ref()
            .map(|annot| self.resolve_type_annot_reporting(annot))
            .unwrap_or(Type::Unknown);

        if matches!(self.subst.resolve_type(ret_ty), Type::TypeIs(_)) {
            let consistent = narrowed_param
                .type_annot
                .as_ref()
                .map(|annot| self.typeis_predicate_consistent_with_param_annot(&predicate_ty, annot))
                .unwrap_or_else(|| {
                    assignable::is_assignable(&predicate_ty, &param_ty, &self.subst, &self.hierarchy)
                });
            if !consistent {
                self.errors.push(TypeError::other(
                    "TypeIs narrowed type is not consistent with the input parameter type",
                    fun.span,
                ));
            }
        }

        let _ = is_classmethod;
    }

    fn typeis_predicate_consistent_with_param_annot(
        &mut self,
        predicate_ty: &Type,
        annot: &TypeAnnot,
    ) -> bool {
        match (&self.subst.resolve_type(predicate_ty), &annot.kind) {
            (Type::List(inner), TypeAnnotKind::Subscript { name, args })
                if matches!(name.as_str(), "list" | "List") && args.len() == 1 =>
            {
                self.type_matches_param_annotation_exact(inner, &args[0])
            }
            (Type::Set(inner), TypeAnnotKind::Subscript { name, args })
                if matches!(name.as_str(), "set" | "Set") && args.len() == 1 =>
            {
                self.type_matches_param_annotation_exact(inner, &args[0])
            }
            (Type::Dict(key, value), TypeAnnotKind::Subscript { name, args })
                if matches!(name.as_str(), "dict" | "Dict") && args.len() == 2 =>
            {
                self.type_matches_param_annotation_exact(key, &args[0])
                    && self.type_matches_param_annotation_exact(value, &args[1])
            }
            _ => {
                let annot_ty = self.resolve_type_annot_reporting(annot);
                assignable::is_assignable(
                    &self.subst.resolve_type(predicate_ty),
                    &self.subst.resolve_type(&annot_ty),
                    &self.subst,
                    &self.hierarchy,
                )
            }
        }
    }

    fn type_matches_param_annotation_exact(&mut self, ty: &Type, annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) if name == "object" => {
                matches!(self.subst.resolve_type(ty), Type::Record { name, .. } if name == "object")
            }
            _ => {
                let annot_ty = self.resolve_type_annot_reporting(annot);
                Self::assert_type_equivalent(&self.subst.resolve_type(ty), &self.subst.resolve_type(&annot_ty))
            }
        }
    }

    pub(super) fn check_kwargs_unpack_param_rules(&mut self, fun: &FunDef) {
        let Some(kwargs_param) = fun.params.iter().find(|param| matches!(param.kind, uir::ParamKind::Kwargs)) else {
            return;
        };
        let Some(annot) = &kwargs_param.type_annot else {
            return;
        };
        let Some(unpack_name) = Self::unpack_typeddict_name_from_annot(annot) else {
            if Self::annot_contains_unpack(annot) {
                self.errors.push(TypeError::other(
                    "unpacked value for **kwargs must be a TypedDict",
                    kwargs_param.span,
                ));
            }
            return;
        };
        let Some(_td_fields) = self.collect_typeddict_fields(&unpack_name) else {
            self.errors.push(TypeError::other(
                "unpacked value for **kwargs must be a TypedDict",
                kwargs_param.span,
            ));
            return;
        };
        if let Some(td_fields) = self.collect_typeddict_fields(&unpack_name) {
            for param in &fun.params {
                if matches!(
                    param.kind,
                    uir::ParamKind::PositionalOnly | uir::ParamKind::Args | uir::ParamKind::Kwargs
                ) {
                    continue;
                }
                if td_fields.contains_key(&param.name) {
                    self.errors.push(TypeError::other(
                        format!("parameter '{}' overlaps with the TypedDict", param.name),
                        param.span,
                    ));
                }
            }
        }
    }

    pub(super) fn unpack_typeddict_name_from_annot(annot: &TypeAnnot) -> Option<String> {
        match &annot.kind {
            TypeAnnotKind::Unpack(inner) => {
                let TypeAnnotKind::Named(td_name) = &inner.kind else {
                    return None;
                };
                Some(td_name.clone())
            }
            TypeAnnotKind::Subscript { name, args } => {
                if name != "Unpack" || args.len() != 1 {
                    return None;
                }
                let TypeAnnotKind::Named(td_name) = &args[0].kind else {
                    return None;
                };
                Some(td_name.clone())
            }
            _ => None,
        }
    }
}
