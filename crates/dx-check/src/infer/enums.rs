use super::*;

impl Checker {
    pub(super) fn check_enum_definition(&mut self, class: &ClassDef, _base_names: &[String]) {
        let Some(class_info) = self.class_infos.get(&class.name).cloned() else {
            return;
        };
        let explicit_value_ty = class.body.iter().find_map(|stmt| {
            let StmtKind::Assign { target, type_annot: Some(annot), .. } = &stmt.kind else {
                return None;
            };
            let Pattern::Name(name, _) = target else {
                return None;
            };
            if name == "_value_" {
                Some(self.resolve_type_annot_reporting(annot))
            } else {
                None
            }
        });
        let constructor_assigns_value = class.body.iter().any(|stmt| match &stmt.kind {
            StmtKind::FunDef(fun) if fun.name == "__init__" => Self::function_assigns_enum_value(fun),
            StmtKind::Decorated { inner, .. } => {
                if let StmtKind::FunDef(fun) = &inner.kind {
                    fun.name == "__init__" && Self::function_assigns_enum_value(fun)
                } else {
                    false
                }
            }
            _ => false,
        });

        let mut next_auto_value: i64 = 1;
        for stmt in &class.body {
            let StmtKind::Assign { target, type_annot, value } = &stmt.kind else {
                continue;
            };
            let Pattern::Name(name, _) = target else {
                continue;
            };
            if name.starts_with('_')
                || !name.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
            {
                continue;
            }

            if type_annot.is_some() {
                self.errors.push(TypeError::other(
                    "enum members should not have explicit type annotations",
                    stmt.span,
                ));
                continue;
            }

            let member_value_ty = self.enum_member_value_type(value, &mut next_auto_value);
            if !class_info.has_explicit_init {
                if let Some(expected_value_ty) = explicit_value_ty.as_ref() {
                    if !assignable::is_assignable(&member_value_ty, expected_value_ty, &self.subst, &self.hierarchy) {
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(expected_value_ty),
                            self.subst.display_type(&member_value_ty),
                            stmt.span,
                        ));
                    }
                }
            } else if constructor_assigns_value {
                let expected_arity = class_info.explicit_init_params.len();
                let actual_arity = match &value.kind {
                    ExprKind::Tuple(items) => items.len(),
                    _ => 1,
                };
                if actual_arity != expected_arity {
                    self.errors.push(TypeError::other(
                        "enum member value is incompatible with constructor signature",
                        stmt.span,
                    ));
                }
            }
        }
    }

    pub(super) fn enum_member_value_type(&mut self, expr: &Expr, next_auto_value: &mut i64) -> Type {
        match &expr.kind {
            ExprKind::Call { func, args, kwargs } if args.is_empty() && kwargs.is_empty() => {
                if matches!(&func.kind, ExprKind::Ident(name) if name == "auto") {
                    let value = *next_auto_value;
                    *next_auto_value += 1;
                    Type::Literal(LiteralValue::Int(value))
                } else {
                    self.infer_expr(expr).unwrap_or(Type::Unknown)
                }
            }
            ExprKind::Tuple(items) if !items.is_empty() => self.infer_expr(&items[0]).unwrap_or(Type::Unknown),
            _ => self.infer_expr(expr).unwrap_or(Type::Unknown),
        }
    }

    pub(super) fn function_assigns_enum_value(fun: &FunDef) -> bool {
        fn block_has_value_assign(stmts: &[Stmt]) -> bool {
            for stmt in stmts {
                match &stmt.kind {
                    StmtKind::Reassign { target, .. } | StmtKind::AnnReassign { target, .. } => {
                        if let ExprKind::Member { obj, field } = &target.kind
                            && field == "_value_"
                            && matches!(&obj.kind, ExprKind::Ident(name) if name == "self")
                        {
                            return true;
                        }
                    }
                    StmtKind::If { branches, else_body } => {
                        if branches.iter().any(|(_, body)| block_has_value_assign(body))
                            || else_body.as_ref().is_some_and(|body| block_has_value_assign(body))
                        {
                            return true;
                        }
                    }
                    StmtKind::While { body, .. }
                    | StmtKind::For { body, .. }
                    | StmtKind::With { body, .. } => {
                        if block_has_value_assign(body) {
                            return true;
                        }
                    }
                    StmtKind::Try { try_body, except_handlers, else_body, finally_body } => {
                        if block_has_value_assign(try_body)
                            || except_handlers.iter().any(|h| block_has_value_assign(&h.body))
                            || else_body.as_ref().is_some_and(|body| block_has_value_assign(body))
                            || finally_body.as_ref().is_some_and(|body| block_has_value_assign(body))
                        {
                            return true;
                        }
                    }
                    StmtKind::Match { arms, .. } => {
                        if arms.iter().any(|arm| block_has_value_assign(&arm.body)) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            false
        }

        block_has_value_assign(&fun.body)
    }
}
