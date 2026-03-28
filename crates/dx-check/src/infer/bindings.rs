use super::*;

impl Checker {
    pub(super) fn bind_pattern_annotated(&mut self, pattern: &Pattern, ty: &Type, mutable: bool) {
        match pattern {
            Pattern::Name(name, span) => {
                self.env.bind_annotated(name.clone(), ty.clone(), mutable);
                self.bindings.push((name.clone(), ty.clone(), *span));
            }
            _ => self.bind_pattern(pattern, ty, mutable),
        }
    }

    pub(super) fn bind_pattern_annotated_with_callable_signature(
        &mut self,
        pattern: &Pattern,
        ty: &Type,
        mutable: bool,
        callable_sig: Option<&CallableSignature>,
    ) {
        match pattern {
            Pattern::Name(name, span) => {
                if let Some(sig) = callable_sig {
                    self.env.bind_annotated_with_callable_params(
                        name.clone(),
                        ty.clone(),
                        mutable,
                        Self::callable_param_bindings(&sig.params),
                    );
                } else {
                    self.env.bind_annotated(name.clone(), ty.clone(), mutable);
                }
                self.bindings.push((name.clone(), ty.clone(), *span));
            }
            _ => self.bind_pattern(pattern, ty, mutable),
        }
    }

    pub(super) fn bind_param(&mut self, param: &Param, ty: &Type) {
        let bound_ty = match self.subst.resolve_type(ty) {
            Type::Var(id) => self
                .type_var_defs
                .get(&id)
                .and_then(|def| def.upper_bound.as_deref())
                .cloned(),
            _ => None,
        };
        let bind_ty = bound_ty.unwrap_or_else(|| ty.clone());
        let annotated = param.type_annot.is_some()
            && !matches!(param.kind, uir::ParamKind::Args | uir::ParamKind::Kwargs);
        self.env
            .bind_param(param.name.clone(), bind_ty, param.kind, annotated);
    }

    pub(super) fn bind_param_for_function(&mut self, param: &Param, ty: &Type) {
        if matches!(param.kind, uir::ParamKind::Kwargs) {
            if let Some(annot) = &param.type_annot {
                if let Some(td_name) = Self::unpack_typeddict_name_from_annot(annot) {
                    if let Some(td_ty) = self.nominal_record_type(&td_name) {
                        self.env.bind_annotated(param.name.clone(), td_ty, false);
                        if let Some(scope) = self.kwargs_unpack_param_scopes.last_mut() {
                            scope.insert(param.name.clone());
                        }
                        return;
                    }
                }
            }
        }
        self.bind_param(param, ty);
    }

    pub(super) fn bind_pattern(&mut self, pattern: &Pattern, ty: &Type, mutable: bool) {
        match pattern {
            Pattern::Name(name, span) => {
                self.env.bind(name.clone(), ty.clone(), mutable);
                self.bindings.push((name.clone(), ty.clone(), *span));
            }
            Pattern::Tuple(pats, _) => {
                if let Some(elts) = self.namedtuple_items(ty) {
                    if pats.len() != elts.len() {
                        let msg = if pats.len() < elts.len() {
                            "too few values to unpack"
                        } else {
                            "too many values to unpack"
                        };
                        self.errors
                            .push(TypeError::other(msg, self.pattern_span(pattern)));
                    }
                    for (i, p) in pats.iter().enumerate() {
                        if i < elts.len() {
                            self.bind_pattern(p, &elts[i], mutable);
                        }
                    }
                } else if let Type::Tuple(elts) = &self.subst.resolve_type(ty) {
                    for (i, p) in pats.iter().enumerate() {
                        if i < elts.len() {
                            self.bind_pattern(p, &elts[i], mutable);
                        }
                    }
                } else {
                    for p in pats {
                        let tv = Type::Var(self.fresh.fresh_type_var());
                        self.bind_pattern(p, &tv, mutable);
                    }
                }
            }
            Pattern::Star(Some(name), _) => {
                self.env.bind(
                    name.clone(),
                    Type::List(Box::new(Type::Var(self.fresh.fresh_type_var()))),
                    mutable,
                );
            }
            Pattern::Star(None, _) | Pattern::Wildcard(_) => {}
        }
    }

    pub(super) fn bind_pattern_with_callable_signature(
        &mut self,
        pattern: &Pattern,
        ty: &Type,
        mutable: bool,
        callable_sig: Option<&CallableSignature>,
    ) {
        match pattern {
            Pattern::Name(name, span) => {
                if let Some(sig) = callable_sig {
                    self.env.bind_with_callable_params(
                        name.clone(),
                        ty.clone(),
                        mutable,
                        Self::callable_param_bindings(&sig.params),
                    );
                } else {
                    self.env.bind(name.clone(), ty.clone(), mutable);
                }
                self.bindings.push((name.clone(), ty.clone(), *span));
            }
            _ => self.bind_pattern(pattern, ty, mutable),
        }
    }

    pub(super) fn pattern_span(&self, pattern: &Pattern) -> Span {
        match pattern {
            Pattern::Name(_, span)
            | Pattern::Tuple(_, span)
            | Pattern::Star(_, span)
            | Pattern::Wildcard(span) => *span,
        }
    }
}
