use super::*;
use crate::env::Binding;
use std::collections::HashMap;

impl Checker {
    fn stmt_escapes_current_block(stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Return(_) | StmtKind::Raise { .. } | StmtKind::Break | StmtKind::Continue => true,
            StmtKind::If { branches, else_body } => {
                !branches.is_empty()
                    && branches
                        .iter()
                        .all(|(_, body)| Self::body_escapes_current_block(body))
                    && else_body
                        .as_ref()
                        .is_some_and(|body| Self::body_escapes_current_block(body))
            }
            StmtKind::Match { arms, .. } => {
                !arms.is_empty()
                    && arms
                        .iter()
                        .all(|arm| Self::body_escapes_current_block(&arm.body))
            }
            StmtKind::Try {
                try_body,
                except_handlers,
                else_body,
                finally_body,
            } => {
                if finally_body
                    .as_ref()
                    .is_some_and(|body| Self::body_escapes_current_block(body))
                {
                    return true;
                }
                if except_handlers.is_empty() {
                    return false;
                }
                let try_escapes = Self::body_escapes_current_block(try_body);
                let except_escapes = except_handlers
                    .iter()
                    .all(|handler| Self::body_escapes_current_block(&handler.body));
                let else_escapes = else_body
                    .as_ref()
                    .is_none_or(|body| Self::body_escapes_current_block(body));
                try_escapes && except_escapes && else_escapes
            }
            _ => false,
        }
    }

    fn body_escapes_current_block(stmts: &[Stmt]) -> bool {
        for stmt in stmts {
            if Self::stmt_escapes_current_block(stmt) {
                return true;
            }
        }
        false
    }

    fn merge_branch_scope_bindings(branch_scopes: &[HashMap<String, Binding>]) -> HashMap<String, Binding> {
        let Some(first) = branch_scopes.first() else {
            return HashMap::new();
        };
        let mut merged: HashMap<String, Binding> = HashMap::new();
        for (name, first_binding) in first {
            let mut all_present = true;
            let mut tys = vec![first_binding.ty.clone()];
            let mut mutable = first_binding.mutable;
            let mut runtime_value = first_binding.runtime_value;
            let mut annotated = first_binding.annotated;
            let mut is_final = first_binding.is_final;
            let callable_params = None;
            let mut param_kind = first_binding.param_kind;

            for scope in &branch_scopes[1..] {
                let Some(binding) = scope.get(name) else {
                    all_present = false;
                    break;
                };
                if !tys.contains(&binding.ty) {
                    tys.push(binding.ty.clone());
                }
                mutable |= binding.mutable;
                runtime_value |= binding.runtime_value;
                annotated &= binding.annotated;
                is_final &= binding.is_final;
                if param_kind != binding.param_kind {
                    param_kind = None;
                }
            }

            if !all_present {
                continue;
            }

            let ty = match tys.len() {
                0 => Type::Unknown,
                1 => tys.into_iter().next().unwrap(),
                _ => Type::Union(tys),
            };
            merged.insert(
                name.clone(),
                Binding {
                    ty,
                    mutable,
                    runtime_value,
                    annotated,
                    is_final,
                    callable_params,
                    param_kind,
                },
            );
        }
        merged
    }

    fn narrowed_else_scope_snapshot(
        &self,
        name: &str,
        else_ty: &Type,
    ) -> Option<HashMap<String, Binding>> {
        let mut scope = self.env.current_scope_snapshot();
        let binding = scope.get_mut(name)?;
        binding.ty = else_ty.clone();
        Some(scope)
    }

    pub(super) fn check_for(
        &mut self,
        target: &Pattern,
        iter: &Expr,
        body: &[Stmt],
        else_body: Option<&[Stmt]>,
        _span: Span,
    ) -> Result<(), TypeError> {
        if let Pattern::Name(name, span) = target {
            if let Some(existing) = self.env.lookup(name) {
                if existing.is_final {
                    self.errors.push(TypeError::other(
                        format!("cannot assign to Final variable '{}'", name),
                        *span,
                    ));
                }
            }
        }

        let iter_ty = self.infer_expr(iter)?;
        let elem_ty = self.element_type(&iter_ty);

        self.env.push_scope();
        self.bind_pattern(target, &elem_ty, false);
        for stmt in body {
            if let Err(e) = self.check_stmt(stmt) {
                self.errors.push(e);
            }
        }
        let leaked = self.env.current_scope_snapshot();
        self.env.pop_scope();
        self.env.merge_into_current_scope(leaked);
        if let Some(else_body) = else_body {
            self.env.push_scope();
            for stmt in else_body {
                if let Err(e) = self.check_stmt(stmt) {
                    self.errors.push(e);
                }
            }
            let leaked = self.env.current_scope_snapshot();
            self.env.pop_scope();
            self.env.merge_into_current_scope(leaked);
        }
        Ok(())
    }

    pub(super) fn check_while(
        &mut self,
        cond: &Expr,
        body: &[Stmt],
        else_body: Option<&[Stmt]>,
        _span: Span,
    ) -> Result<(), TypeError> {
        let _ = self.infer_expr(cond)?;

        self.env.push_scope();
        for stmt in body {
            if let Err(e) = self.check_stmt(stmt) {
                self.errors.push(e);
            }
        }
        self.env.pop_scope();
        if let Some(else_body) = else_body {
            self.env.push_scope();
            for stmt in else_body {
                if let Err(e) = self.check_stmt(stmt) {
                    self.errors.push(e);
                }
            }
            let leaked = self.env.current_scope_snapshot();
            self.env.pop_scope();
            self.env.merge_into_current_scope(leaked);
        }
        Ok(())
    }

    pub(super) fn check_if(
        &mut self,
        branches: &[(Expr, Vec<Stmt>)],
        else_body: &Option<Vec<Stmt>>,
        _span: Span,
    ) -> Result<(), TypeError> {
        let mut last_narrowing: Option<(String, Type, Type)> = None;
        let mut branch_taken = false;
        let mut else_is_runtime_known = true;
        let mut runtime_branch_scopes: Vec<HashMap<String, Binding>> = Vec::new();

        for (cond, body) in branches {
            if branch_taken {
                break;
            }
            let is_type_checking = Self::is_type_checking_guard(cond);
            let is_not_type_checking = Self::is_not_type_checking_guard(cond);
            let known_truth = Self::evaluate_runtime_guard(cond);

            if !is_not_type_checking {
                let _ = self.infer_expr(cond)?;
            }

            if is_not_type_checking {
                continue;
            }
            if matches!(known_truth, Some(false)) {
                last_narrowing = self.analyze_narrowing(cond);
                continue;
            }
            if known_truth.is_none() && !is_type_checking {
                else_is_runtime_known = false;
            }

            let narrowing = self.analyze_narrowing(cond);
            if let Some((ref name, _, _)) = narrowing {
                self.mark_assert_type_flow_sensitive_name(name);
            }
            let present_key_narrowing = self.analyze_typeddict_key_presence(cond);

            if is_type_checking || matches!(known_truth, Some(true)) {
                for stmt in body {
                    if let Err(e) = self.check_stmt(stmt) {
                        self.errors.push(e);
                    }
                }
            } else {
                self.env.push_scope();
                if let Some((ref name, ref narrow_ty, _)) = narrowing {
                    let annotated = self.env.lookup(name).is_some_and(|binding| binding.annotated);
                    if annotated {
                        self.env.bind_annotated(name.clone(), narrow_ty.clone(), true);
                    } else {
                        self.env.bind(name.clone(), narrow_ty.clone(), true);
                    }
                }
                if let Some((ref binding_name, ref key_name)) = present_key_narrowing {
                    self.push_typeddict_present_key(binding_name, key_name);
                }
                for stmt in body {
                    if let Err(e) = self.check_stmt(stmt) {
                        self.errors.push(e);
                    }
                }
                if !Self::body_escapes_current_block(body) {
                    runtime_branch_scopes.push(self.env.current_scope_snapshot());
                }
                if present_key_narrowing.is_some() {
                    self.pop_typeddict_present_key();
                }
                self.env.pop_scope();
            }

            last_narrowing = narrowing;
            if matches!(known_truth, Some(true)) || is_type_checking {
                branch_taken = true;
            }
        }

        if !branch_taken && let Some(body) = else_body {
            if else_is_runtime_known {
                for stmt in body {
                    if let Err(e) = self.check_stmt(stmt) {
                        self.errors.push(e);
                    }
                }
            } else {
                self.env.push_scope();
                if let Some((ref name, _, ref else_ty)) = last_narrowing {
                    let annotated = self.env.lookup(name).is_some_and(|binding| binding.annotated);
                    if annotated {
                        self.env.bind_annotated(name.clone(), else_ty.clone(), true);
                    } else {
                        self.env.bind(name.clone(), else_ty.clone(), true);
                    }
                }
                for stmt in body {
                    if let Err(e) = self.check_stmt(stmt) {
                        self.errors.push(e);
                    }
                }
                if !Self::body_escapes_current_block(body) {
                    runtime_branch_scopes.push(self.env.current_scope_snapshot());
                }
                self.env.pop_scope();
            }
        }

        if else_body.is_none()
            && branches.len() == 1
            && !runtime_branch_scopes.is_empty()
            && let Some((ref name, _, ref else_ty)) = last_narrowing
            && let Some(else_scope) = self.narrowed_else_scope_snapshot(name, else_ty)
        {
            runtime_branch_scopes.push(else_scope);
        }

        if !runtime_branch_scopes.is_empty() && (else_body.is_some() || branches.len() == 1) {
            let merged = Self::merge_branch_scope_bindings(&runtime_branch_scopes);
            self.env.merge_into_current_scope(merged);
        }
        Ok(())
    }

    pub(super) fn check_with(
        &mut self,
        context: &Expr,
        name: Option<&Pattern>,
        body: &[Stmt],
        span: Span,
    ) -> Result<(), TypeError> {
        if let Some(Pattern::Name(n, _)) = name {
            if let Some(existing) = self.env.lookup(n) {
                if existing.is_final {
                    self.errors.push(TypeError::other(
                        format!("cannot assign to Final variable '{}'", n),
                        span,
                    ));
                }
            }
        }

        let ctx_ty = self.infer_expr(context)?;

        self.env.push_scope();
        if let Some(pattern) = name {
            self.bind_pattern(pattern, &ctx_ty, false);
        }
        for stmt in body {
            if let Err(e) = self.check_stmt(stmt) {
                self.errors.push(e);
            }
        }
        let leaked = self.env.current_scope_snapshot();
        self.env.pop_scope();
        self.env.merge_into_current_scope(leaked);
        Ok(())
    }

    pub(super) fn evaluate_runtime_guard(expr: &Expr) -> Option<bool> {
        fn runtime_version() -> (i64, i64, i64) {
            (3, 11, 0)
        }
        fn runtime_platform() -> &'static str {
            match std::env::consts::OS {
                "macos" => "darwin",
                other => other,
            }
        }
        fn version_tuple(expr: &Expr) -> Option<(i64, i64, i64)> {
            let ExprKind::Tuple(items) = &expr.kind else { return None; };
            let mut out = [0_i64; 3];
            if items.len() != 2 {
                return None;
            }
            for (idx, item) in items.iter().enumerate() {
                let ExprKind::Int(n) = item.kind else { return None; };
                out[idx] = n;
            }
            Some((out[0], out[1], out[2]))
        }
        fn sys_attr_name(expr: &Expr) -> Option<&str> {
            let ExprKind::Member { obj, field } = &expr.kind else { return None; };
            let ExprKind::Ident(root) = &obj.kind else { return None; };
            match (root.as_str(), field.as_str()) {
                ("sys", "version_info") => Some("sys.version_info"),
                ("sys", "platform") => Some("sys.platform"),
                _ => None,
            }
        }

        let ExprKind::BinOp { op, left, right } = &expr.kind else {
            return None;
        };
        match (sys_attr_name(left), &right.kind) {
            (Some("sys.version_info"), _) => {
                if let ExprKind::Tuple(items) = &right.kind
                    && items.len() == 3
                {
                    return Some(false);
                }
                let actual = runtime_version();
                let expected = version_tuple(right)?;
                Some(match op {
                    BinOp::Lt => actual < expected,
                    BinOp::LtEq => actual <= expected,
                    BinOp::Gt => actual > expected,
                    BinOp::GtEq => actual >= expected,
                    BinOp::Eq => actual == expected,
                    BinOp::NotEq => actual != expected,
                    _ => return None,
                })
            }
            (Some("sys.platform"), ExprKind::Str(expected)) => Some(match op {
                BinOp::Eq => runtime_platform() == expected,
                BinOp::NotEq => runtime_platform() != expected,
                _ => return None,
            }),
            _ => None,
        }
    }

    pub(super) fn is_type_checking_guard(expr: &Expr) -> bool {
        matches!(&expr.kind, ExprKind::Ident(name) if name == "TYPE_CHECKING")
    }

    pub(super) fn is_not_type_checking_guard(expr: &Expr) -> bool {
        if let ExprKind::UnaryOp { op: UnaryOp::Not, operand } = &expr.kind {
            Self::is_type_checking_guard(operand)
        } else {
            false
        }
    }
}
