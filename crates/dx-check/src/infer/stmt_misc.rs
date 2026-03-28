use super::*;

impl Checker {
    pub(super) fn check_match_stmt(&mut self, subject: &Expr, arms: &[uir::MatchArm]) -> Result<(), TypeError> {
        let subject_ty = self.infer_expr(subject)?;
        let mut remaining_subject_ty = subject_ty.clone();
        for arm in arms {
            self.env.push_scope();
            if let ExprKind::Ident(subject_name) = &subject.kind {
                let annotated = self.env.lookup(subject_name).is_some_and(|binding| binding.annotated);
                if annotated {
                    self.env.bind_annotated(subject_name.clone(), remaining_subject_ty.clone(), true);
                } else {
                    self.env.bind(subject_name.clone(), remaining_subject_ty.clone(), true);
                }
                if let ExprKind::Tuple(items) = &arm.pattern.kind
                    && let Some(narrowed) = Self::narrow_tuple_type_by_pattern(&remaining_subject_ty, items)
                {
                    if annotated {
                        self.env.bind_annotated(subject_name.clone(), narrowed, true);
                    } else {
                        self.env.bind(subject_name.clone(), narrowed, true);
                    }
                }
            }
            let _ = self.infer_expr(&arm.pattern);
            if let Some(guard) = &arm.guard {
                let _ = self.infer_expr(guard);
            }
            for stmt in &arm.body {
                if let Err(e) = self.check_stmt(stmt) {
                    self.errors.push(e);
                }
            }
            self.env.pop_scope();
            if let ExprKind::Tuple(items) = &arm.pattern.kind {
                remaining_subject_ty = Self::remove_tuple_pattern_members(&remaining_subject_ty, items);
            }
        }
        Ok(())
    }

    pub(super) fn check_try_stmt(
        &mut self,
        try_body: &[Stmt],
        except_handlers: &[uir::ExceptHandler],
        else_body: &Option<Vec<Stmt>>,
        finally_body: &Option<Vec<Stmt>>,
    ) -> Result<(), TypeError> {
        for s in try_body {
            if let Err(e) = self.check_stmt(s) {
                self.errors.push(e);
            }
        }
        for handler in except_handlers {
            self.env.push_scope();
            if let Some(exc_type) = &handler.exception_type {
                let _ = self.infer_expr(exc_type);
            }
            if let Some(name) = &handler.name {
                self.env.bind(name.clone(), Type::Unknown, false);
            }
            for s in &handler.body {
                if let Err(e) = self.check_stmt(s) {
                    self.errors.push(e);
                }
            }
            self.env.pop_scope();
        }
        if let Some(body) = else_body {
            for s in body {
                if let Err(e) = self.check_stmt(s) {
                    self.errors.push(e);
                }
            }
        }
        if let Some(body) = finally_body {
            for s in body {
                if let Err(e) = self.check_stmt(s) {
                    self.errors.push(e);
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_raise_stmt(
        &mut self,
        exception: &Option<Expr>,
        cause: &Option<Expr>,
    ) -> Result<(), TypeError> {
        if let Some(e) = exception {
            self.infer_expr(e)?;
        }
        if let Some(c) = cause {
            self.infer_expr(c)?;
        }
        Ok(())
    }

    pub(super) fn check_delete_stmt(&mut self, targets: &[Expr]) -> Result<(), TypeError> {
        for t in targets {
            match &t.kind {
                ExprKind::Member { obj, field } => {
                    let obj_ty = self.infer_expr(obj)?;
                    if let Type::Record { name, .. } = self.subst.resolve_type(&obj_ty)
                        && self.class_infos.get(&name).is_some_and(|info| info.is_namedtuple)
                    {
                        self.errors.push(TypeError::other(
                            format!("cannot delete NamedTuple field '{}'", field),
                            t.span,
                        ));
                    }
                }
                ExprKind::Index { obj, .. } => {
                    let obj_ty = self.infer_expr(obj)?;
                    if let Type::Record { name, .. } = self.subst.resolve_type(&obj_ty) {
                        if self.class_infos.get(&name).is_some_and(|info| info.is_namedtuple) {
                            self.errors.push(TypeError::other("cannot delete NamedTuple index", t.span));
                        } else if self.class_infos.get(&name).is_some_and(|info| info.is_typeddict)
                            && let ExprKind::Index { index, .. } = &t.kind
                            && let ExprKind::Str(key_name) = &index.kind
                            && let Some(td_fields) = self.collect_typeddict_fields(&name)
                            && let Some(field) = td_fields.get(key_name)
                        {
                            if field.is_readonly {
                                self.errors.push(TypeError::other(
                                    format!("cannot delete read-only key '{}' of TypedDict '{}'", key_name, name),
                                    t.span,
                                ));
                            } else if field.is_required {
                                self.errors.push(TypeError::other(
                                    format!("cannot delete required key '{}' of TypedDict '{}'", key_name, name),
                                    t.span,
                                ));
                            }
                        }
                    }
                    if let ExprKind::Index { index, .. } = &t.kind {
                        self.infer_expr(index)?;
                    }
                }
                _ => {
                    self.infer_expr(t)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_assert_stmt(
        &mut self,
        test: &Expr,
        msg: &Option<Expr>,
    ) -> Result<(), TypeError> {
        self.infer_expr(test)?;
        if let Some((name, narrow_ty, _)) = self.analyze_narrowing(test) {
            if self.env.lookup(&name).is_some_and(|binding| binding.annotated) {
                self.env.bind_annotated(name.clone(), narrow_ty, true);
            } else {
                self.env.bind(name.clone(), narrow_ty, true);
            }
            self.mark_assert_type_flow_sensitive_name(&name);
        }
        if let Some(m) = msg {
            self.infer_expr(m)?;
        }
        Ok(())
    }
}
