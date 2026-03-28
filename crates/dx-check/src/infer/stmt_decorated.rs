use super::*;

impl Checker {
    pub(super) fn check_decorated_stmt(
        &mut self,
        decorators: &[Expr],
        inner: &Stmt,
        stmt_span: Span,
    ) -> Result<(), TypeError> {
        let is_overload = decorators.iter().any(|d| {
            matches!(&d.kind, ExprKind::Ident(n) if n == "overload")
        });
        for d in decorators {
            if let Err(e) = self.infer_expr(d)
                && (matches!(e.kind, TypeErrorKind::UndefinedVariable(_))
                    || Self::should_report_expr_error(&e))
            {
                self.errors.push(e);
            }
        }
        if is_overload {
            if let StmtKind::FunDef(fun) = &inner.kind {
                if self.in_class_body {
                    let param_types: Vec<Type> = fun
                        .params
                        .iter()
                        .map(|p| {
                            if let Some(annot) = &p.type_annot {
                                self.resolve_type_annot(annot).unwrap_or(Type::Unknown)
                            } else {
                                Type::Unknown
                            }
                        })
                        .collect();
                    let ret_ty = if let Some(rt) = &fun.return_type {
                        self.resolve_type_annot(rt).unwrap_or(Type::Unknown)
                    } else {
                        Type::Unknown
                    };
                    let effect = EffectRow::Var(self.fresh.fresh_effect_var());
                    let fun_type = Type::Fun {
                        params: param_types,
                        effect,
                        ret: Box::new(ret_ty),
                    };
                    self.overloads
                        .entry(fun.name.clone())
                        .or_default()
                        .push(fun_type);
                    self.overload_meta
                        .entry(fun.name.clone())
                        .or_default()
                        .push(OverloadSigMeta {
                            min_arity: fun
                                .params
                                .iter()
                                .filter(|p| {
                                    p.default.is_none()
                                        && !matches!(p.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs)
                                })
                                .count(),
                            max_arity: if fun.params.iter().any(|p| matches!(p.kind, uir::ParamKind::Args)) {
                                None
                            } else {
                                Some(
                                    fun.params
                                        .iter()
                                        .filter(|p| !matches!(p.kind, uir::ParamKind::Kwargs))
                                        .count(),
                                )
                            },
                            has_varargs: fun.params.iter().any(|p| matches!(p.kind, uir::ParamKind::Args)),
                            has_varkwargs: fun.params.iter().any(|p| matches!(p.kind, uir::ParamKind::Kwargs)),
                            varargs_index: fun.params.iter().position(|p| matches!(p.kind, uir::ParamKind::Args)),
                            params: fun
                                .params
                                .iter()
                                .map(|param| OverloadParamMeta {
                                    name: Some(param.name.clone()),
                                    kind: param.kind,
                                    has_default: param.default.is_some(),
                                    annotation_unpack: matches!(
                                        param.type_annot.as_ref().map(|annot| &annot.kind),
                                        Some(TypeAnnotKind::Unpack(_))
                                    ),
                                    paramspec_component: match param.type_annot.as_ref().map(|annot| &annot.kind) {
                                        Some(TypeAnnotKind::Named(name)) if name.ends_with(".args") => Some(true),
                                        Some(TypeAnnotKind::Named(name)) if name.ends_with(".kwargs") => Some(false),
                                        _ => None,
                                    },
                                    literal_bool: None,
                                    default_bool: None,
                                })
                                .collect(),
                            generator_sig: None,
                            is_deprecated: Self::decorators_contain_deprecated(decorators),
                        });
                }
            }
            return Ok(());
        }

        let is_final = decorators.iter().any(|d| {
            matches!(&d.kind, ExprKind::Ident(n) if n == "final")
                || matches!(&d.kind, ExprKind::Member { obj, field }
                    if field == "final" && matches!(&obj.kind, ExprKind::Ident(m) if m == "typing"))
        });
        if is_final {
            if let StmtKind::ClassDef(cls) = &inner.kind {
                self.final_classes.insert(cls.name.clone());
            }
            if let StmtKind::FunDef(fun) = &inner.kind
                && !self.in_class_body
            {
                self.errors.push(TypeError::other(
                    "@final cannot be applied to a non-method function",
                    stmt_span,
                ));
                self.errors.push(TypeError::other(
                    "@final cannot be applied to a non-method function",
                    fun.span,
                ));
            }
        }
        if let StmtKind::ClassDef(class) = &inner.kind {
            let has_dataclass = decorators.iter().any(|d| {
                matches!(&d.kind, ExprKind::Ident(n) if n == "dataclass")
                    || matches!(&d.kind, ExprKind::Call { func, .. }
                        if matches!(&func.kind, ExprKind::Ident(n) if n == "dataclass"))
                    || matches!(&d.kind, ExprKind::Member { obj, field }
                        if field == "dataclass" && matches!(&obj.kind, ExprKind::Ident(m) if m == "dataclasses"))
                    || matches!(&d.kind, ExprKind::Ident(n) if self.dataclass_transform_names.contains(n))
                    || matches!(&d.kind, ExprKind::Member { field, .. } if self.dataclass_transform_names.contains(field))
                    || matches!(&d.kind, ExprKind::Call { func, .. }
                        if matches!(&func.kind, ExprKind::Ident(n) if self.dataclass_transform_names.contains(n)))
                    || matches!(&d.kind, ExprKind::Call { func, .. }
                        if matches!(&func.kind, ExprKind::Member { field, .. } if self.dataclass_transform_names.contains(field)))
            });
            let dataclass_span = if has_dataclass { Some(stmt_span) } else { None };
            return self.check_classdef_with_dataclass_span(class, dataclass_span);
        }

        let result = self.check_stmt(inner);
        if let StmtKind::FunDef(fun) = &inner.kind {
            for decorator in decorators.iter().rev() {
                let decorator_ty = self.infer_expr(decorator).unwrap_or(Type::Unknown);
                if matches!(self.subst.resolve_type(&decorator_ty), Type::Fun { .. }) {
                    let fun_expr = Expr {
                        kind: ExprKind::Ident(fun.name.clone()),
                        span: fun.span,
                    };
                    if let Ok(decorated_ty) =
                        self.infer_call(decorator, &[fun_expr.clone()], &[], decorator.span)
                    {
                        if let Some(sig) = self.callable_signature_from_expr(&Expr {
                            kind: ExprKind::Ident(fun.name.clone()),
                            span: fun.span,
                        }) {
                            if let Type::Fun { .. } = self.subst.resolve_type(&decorated_ty) {
                                self.env.bind_with_callable_params(
                                    fun.name.clone(),
                                    decorated_ty,
                                    false,
                                    Self::callable_param_bindings(&sig.params),
                                );
                            } else {
                                self.env.bind(fun.name.clone(), decorated_ty, false);
                            }
                        } else {
                            self.env.bind(fun.name.clone(), decorated_ty, false);
                        }
                    }
                }
            }
        }
        result
    }
}
