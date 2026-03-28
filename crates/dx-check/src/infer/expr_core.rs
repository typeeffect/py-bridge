use super::*;

impl Checker {
    fn is_int_like_binop_type(ty: &Type) -> bool {
        match ty {
            Type::Int | Type::Bool => true,
            Type::Literal(LiteralValue::Int(_) | LiteralValue::Bool(_)) => true,
            Type::Union(members) => {
                !members.is_empty() && members.iter().all(Self::is_int_like_binop_type)
            }
            _ => false,
        }
    }

    fn expected_type_allows_literal(&self, lit: &LiteralValue) -> bool {
        fn allows(ty: &Type, lit: &LiteralValue) -> bool {
            match ty {
                Type::Literal(expected) => expected == lit,
                Type::Union(members) => members.iter().any(|member| allows(member, lit)),
                _ => false,
            }
        }

        self.expected_type
            .as_ref()
            .map(|ty| self.subst.resolve_type(ty))
            .is_some_and(|ty| allows(&ty, lit))
    }

    pub(super) fn class_symbol_call_target_from_type(
        &self,
        ty: &Type,
    ) -> Option<(String, Option<Vec<Type>>)> {
        match self.subst.resolve_type(ty) {
            Type::TypeType(inner) => self.class_symbol_call_target_from_type(inner.as_ref()),
            Type::Int => Some(("int".to_string(), None)),
            Type::Float => Some(("float".to_string(), None)),
            Type::Complex => Some(("complex".to_string(), None)),
            Type::Str => Some(("str".to_string(), None)),
            Type::Bool => Some(("bool".to_string(), None)),
            Type::Bytes => Some(("bytes".to_string(), None)),
            Type::TupleVar(_) | Type::Tuple(_) => Some(("tuple".to_string(), None)),
            Type::List(_) => Some(("list".to_string(), None)),
            Type::Dict(_, _) => Some(("dict".to_string(), None)),
            Type::Set(_) => Some(("set".to_string(), None)),
            Type::FrozenSet(_) => Some(("frozenset".to_string(), None)),
            Type::Record { name, fields } if self.is_class_symbol_name(&name) => {
                Some((name, self.type_args_from_record_fields(&fields)))
            }
            _ => None,
        }
    }

    pub(super) fn class_symbol_binding_type(&self, name: &str) -> Type {
        if let Some(typedef) = self.type_defs.get(name) {
            if let Some(base) = &typedef.base_type {
                return Type::Fun {
                    params: vec![base.clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::ValueObject {
                        name: name.to_string(),
                        base: Box::new(base.clone()),
                    }),
                };
            }
        }

        let Some(class_info) = self.class_infos.get(name) else {
            return Type::Unknown;
        };
        if class_info.is_namedtuple {
            return Type::TypeType(Box::new(self.constructor_result_type(name, class_info)));
        }
        if class_info.is_enum {
            return Type::TypeType(Box::new(self.constructor_result_type(name, class_info)));
        }
        if let Some(callable_ty) = self.synthesized_constructor_callable_type(name, class_info) {
            return callable_ty;
        }
        if !class_info.bases.is_empty() {
            return Type::Unknown;
        }

        let params = self
            .type_defs
            .get(name)
            .map(|typedef| typedef.fields.iter().map(|field| field.ty.clone()).collect())
            .unwrap_or_default();
        Type::Fun {
            params,
            effect: EffectRow::Empty,
            ret: Box::new(self.constructor_result_type(name, class_info)),
        }
    }

    pub(super) fn class_symbol_has_nontrivial_bases(&self, name: &str) -> bool {
        self.class_infos
            .get(name)
            .is_some_and(|class_info| !class_info.bases.is_empty())
    }

    pub(super) fn infer_ident_expr(&self, name: &str, span: Span) -> Result<Type, TypeError> {
        if name.is_empty() || !name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') {
            return Ok(Type::Unknown);
        }
        if self.annotated_alias_names.contains(name) {
            return Ok(Type::Record {
                name: name.to_string(),
                fields: vec![],
            });
        }
        if self.expected_type.as_ref().is_some_and(|expected| {
            matches!(self.subst.resolve_type(expected), Type::TypeType(_))
        }) {
            if name == "Callable" {
                return Err(TypeError::other(
                    "Callable is not a valid argument to type[]",
                    span,
                ));
            }
            if let Some(metatype) = self.builtin_class_object_type(name) {
                return Ok(metatype);
            }
            if self.class_infos.contains_key(name) {
                if let Some(metatype) = self.nominal_metatype(name) {
                    return Ok(metatype);
                }
            }
        }
        if self.expected_type.as_ref().is_some_and(|expected| {
            matches!(self.subst.resolve_type(expected), Type::Record { ref name, .. } if self.is_protocol(name))
        }) && self.is_class_symbol_name(name)
        {
            if let Some(metatype) = self.nominal_metatype(name) {
                return Ok(metatype);
            }
        }
        if let Some(binding) = self.env.lookup(name) {
            if !binding.runtime_value {
                return Err(TypeError::undefined_var(name.to_string(), span));
            }
            return Ok(binding.ty.clone());
        }
        if self.function_local_name_scopes.len() > 1
            && self.function_local_name_scopes[..self.function_local_name_scopes.len() - 1]
                .iter()
                .rev()
                .any(|scope| scope.contains(name))
        {
            return Ok(Type::Unknown);
        }
        if self.function_depth > 0 && self.module_runtime_names.contains(name) {
            return Ok(Type::Unknown);
        }
        if name.starts_with('_') {
            return Ok(Type::Unknown);
        }
        Err(TypeError::undefined_var(name.to_string(), span))
    }

    pub(super) fn infer_binop(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        span: Span,
    ) -> Result<Type, TypeError> {
        let lt = self.infer_expr(left)?;
        let rt = self.infer_expr(right)?;
        let left_is_str_literal = matches!(left.kind, ExprKind::Str(_));
        let right_is_str_literal = matches!(right.kind, ExprKind::Str(_));
        if matches!(op, BinOp::Add)
            && let Type::Record { name, .. } = self.subst.resolve_type(&lt)
            && let Some(class_info) = self.class_infos.get(&name)
            && class_info.methods.get("__add__").is_some_and(|member| member.is_deprecated)
        {
            self.errors.push(TypeError::other(
                format!("use of deprecated method '{}.__add__'", name),
                span,
            ));
        }

        match op {
            BinOp::Add | BinOp::Sub => {
                let lt_r = self.subst.resolve_type(&lt);
                let rt_r = self.subst.resolve_type(&rt);
                match (&lt_r, &rt_r) {
                    (Type::Unknown, _) | (_, Type::Unknown) => Ok(Type::Unknown),
                    (Type::Record { name: ln, .. }, Type::Record { name: rn, .. }) if ln == rn => {
                        Ok(lt_r)
                    }
                    (Type::Tensor(ld), Type::Tensor(rd)) => {
                        let result_dims = self.broadcast_dims(ld, rd, span)?;
                        Ok(Type::Tensor(result_dims))
                    }
                    (Type::Tensor(_), _) => Ok(lt_r),
                    (_, Type::Tensor(_)) => Ok(rt_r),
                    (_, Type::Bool) => Ok(lt_r),
                    (Type::Bool, _) => Ok(rt_r),
                    (lhs, rhs) if Self::is_int_like_binop_type(lhs) && Self::is_int_like_binop_type(rhs) => {
                        Ok(Type::Int)
                    }
                    (Type::Float, Type::Int) | (Type::Int, Type::Float) => Ok(Type::Float),
                    (Type::Float | Type::Int, Type::Var(_)) => Ok(rt_r),
                    (Type::Var(_), Type::Float | Type::Int) => Ok(lt_r),
                    (Type::Var(_), Type::Var(_)) => Ok(lt_r),
                    (Type::LiteralString, Type::LiteralString) => Ok(Type::LiteralString),
                    (Type::LiteralString, Type::Str) if right_is_str_literal => Ok(Type::LiteralString),
                    (Type::Str, Type::LiteralString) if left_is_str_literal => Ok(Type::LiteralString),
                    (Type::LiteralString, Type::Str)
                    | (Type::Str, Type::LiteralString)
                    | (Type::Str, Type::Str) => Ok(Type::Str),
                    _ => {
                        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                        if u.unify(&lt, &rt, span).is_err() {
                            Ok(Type::Unknown)
                        } else {
                            Ok(lt)
                        }
                    }
                }
            }
            BinOp::Mul | BinOp::Div
            | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow => {
                let lt_r = self.subst.resolve_type(&lt);
                let rt_r = self.subst.resolve_type(&rt);
                match (&lt_r, &rt_r) {
                    (Type::Unknown, _) | (_, Type::Unknown) => Ok(Type::Unknown),
                    (_, Type::Bool) => Ok(lt_r),
                    (Type::Bool, _) => Ok(rt_r),
                    (lhs, rhs) if Self::is_int_like_binop_type(lhs) && Self::is_int_like_binop_type(rhs) => {
                        Ok(Type::Int)
                    }
                    (Type::Record { name: ln, .. }, Type::Record { name: rn, .. }) if ln == rn => {
                        Ok(lt_r)
                    }
                    (Type::Record { .. }, _) => Ok(lt_r),
                    (_, Type::Record { .. }) => Ok(rt_r),
                    (Type::Tensor(ld), Type::Tensor(rd)) => {
                        let result_dims = self.broadcast_dims(ld, rd, span)?;
                        Ok(Type::Tensor(result_dims))
                    }
                    (Type::Tensor(_), _) => Ok(lt_r),
                    (_, Type::Tensor(_)) => Ok(rt_r),
                    (Type::Float, Type::Int) | (Type::Int, Type::Float) => Ok(Type::Float),
                    (Type::Float | Type::Int, Type::Var(_)) => Ok(rt_r),
                    (Type::Var(_), Type::Float | Type::Int) => Ok(lt_r),
                    (Type::Var(_), Type::Var(_)) => Ok(lt_r),
                    (Type::Str, Type::Int) | (Type::Int, Type::Str) => Ok(Type::Str),
                    _ => {
                        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                        if u.unify(&lt, &rt, span).is_err() {
                            Ok(Type::Unknown)
                        } else {
                            Ok(lt)
                        }
                    }
                }
            }
            BinOp::MatMul => {
                let lt_r = self.subst.resolve_type(&lt);
                let rt_r = self.subst.resolve_type(&rt);
                match (&lt_r, &rt_r) {
                    (Type::Unknown, _) | (_, Type::Unknown) => Ok(Type::Unknown),
                    (Type::Tensor(ld), Type::Tensor(rd)) if ld.len() == 2 && rd.len() == 2 => {
                        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                        u.unify_nat(&ld[1], &rd[0], span)?;
                        Ok(Type::Tensor(vec![ld[0].clone(), rd[1].clone()]))
                    }
                    (Type::Tensor(ld), Type::Tensor(rd)) if ld.len() == 2 && rd.len() == 1 => {
                        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                        u.unify_nat(&ld[1], &rd[0], span)?;
                        Ok(Type::Tensor(vec![ld[0].clone()]))
                    }
                    (Type::Tensor(ld), Type::Tensor(rd)) if ld.len() == 1 && rd.len() == 2 => {
                        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                        u.unify_nat(&ld[0], &rd[0], span)?;
                        Ok(Type::Tensor(vec![rd[1].clone()]))
                    }
                    _ => Ok(Type::Var(self.fresh.fresh_type_var()))
                }
            }
            BinOp::Eq | BinOp::NotEq => Ok(Type::Bool),
            BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq => {
                let lt_r = self.subst.resolve_type(&lt);
                let rt_r = self.subst.resolve_type(&rt);
                if let (
                    Type::Record { name: left, .. },
                    Type::Record { name: right, .. },
                ) = (&lt_r, &rt_r)
                {
                    let left_info = self.class_infos.get(left);
                    let right_info = self.class_infos.get(right);
                    if left == right
                        && left_info.is_some_and(|info| info.is_dataclass && !info.dataclass_order)
                    {
                        self.errors.push(TypeError::other(
                            "comparison methods are not synthesized",
                            span,
                        ));
                    } else if left != right
                        && left_info.is_some_and(|info| info.is_dataclass)
                        && right_info.is_some_and(|info| info.is_dataclass)
                    {
                        self.errors.push(TypeError::other(
                            "comparison is not supported between different dataclass types",
                            span,
                        ));
                    }
                }
                Ok(Type::Bool)
            }
            BinOp::And | BinOp::Or => {
                let lt_r = self.subst.resolve_type(&lt);
                let rt_r = self.subst.resolve_type(&rt);
                let boolish = |ty: &Type| matches!(
                    ty,
                    Type::Bool | Type::Literal(LiteralValue::Bool(_))
                );
                if boolish(&lt_r) && boolish(&rt_r) {
                    Ok(Type::Bool)
                } else if op == BinOp::Or {
                    let lt_non_none = Self::narrow_remove(&lt_r, &Type::None);
                    if lt_non_none == Type::Never {
                        Ok(rt_r)
                    } else if lt_non_none == rt_r {
                        Ok(rt_r)
                    } else if lt_r == rt_r {
                        Ok(lt_r)
                    } else {
                        Ok(Type::Union(vec![lt_r, rt_r]))
                    }
                } else if lt_r == rt_r {
                    Ok(lt_r)
                } else {
                    Ok(Type::Union(vec![lt_r, rt_r]))
                }
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor
            | BinOp::LShift | BinOp::RShift => {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                u.unify(&lt, &Type::Int, span)?;
                u.unify(&rt, &Type::Int, span)?;
                Ok(Type::Int)
            }
            BinOp::In | BinOp::NotIn => Ok(Type::Bool),
            BinOp::Is | BinOp::IsNot => Ok(Type::Bool),
        }
    }

    pub(super) fn infer_unaryop(
        &mut self,
        op: UnaryOp,
        operand: &Expr,
        span: Span,
    ) -> Result<Type, TypeError> {
        if let ExprKind::Int(value) = &operand.kind {
            match op {
                UnaryOp::Neg => {
                    let lit = LiteralValue::Int(-*value);
                    if self.expected_type_allows_literal(&lit) {
                        return Ok(Type::Literal(lit));
                    }
                }
                UnaryOp::Pos => {
                    let lit = LiteralValue::Int(*value);
                    if self.expected_type_allows_literal(&lit) {
                        return Ok(Type::Literal(lit));
                    }
                }
                _ => {}
            }
        }
        let ty = self.infer_expr(operand)?;
        match op {
            UnaryOp::Neg | UnaryOp::Pos => Ok(ty),
            UnaryOp::Not => Ok(Type::Bool),
            UnaryOp::Invert => {
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                u.unify(&ty, &Type::Int, span)?;
                Ok(Type::Int)
            }
        }
    }

    pub(super) fn extract_qualified_name(expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::Ident(name) => Some(name.clone()),
            ExprKind::Member { obj, field } => {
                let prefix = Self::extract_qualified_name(obj)?;
                Some(format!("{prefix}.{field}"))
            }
            _ => None,
        }
    }

    pub(super) fn decorators_contain_deprecated(decorators: &[Expr]) -> bool {
        decorators.iter().any(|d| match &d.kind {
            ExprKind::Ident(name) => name == "deprecated",
            ExprKind::Call { func, .. } => matches!(&func.kind, ExprKind::Ident(name) if name == "deprecated"),
            ExprKind::Member { field, .. } => field == "deprecated",
            _ => false,
        })
    }

    pub(super) fn element_type(&mut self, ty: &Type) -> Type {
        let resolved = self.subst.resolve_type(ty);
        match &resolved {
            Type::Unknown => Type::Unknown,
            Type::List(inner) => inner.as_ref().clone(),
            Type::Dict(k, _) => k.as_ref().clone(),
            Type::Str => Type::Str,
            Type::Record { .. } => self.namedtuple_items(&resolved)
                .and_then(|items| items.first().cloned())
                .unwrap_or_else(|| Type::Var(self.fresh.fresh_type_var())),
            Type::Tuple(elts) if !elts.is_empty() => elts[0].clone(),
            Type::Tensor(dims) if dims.len() == 2 => Type::Tensor(vec![dims[1].clone()]),
            Type::Tensor(dims) if dims.len() == 1 => Type::Float,
            _ => Type::Var(self.fresh.fresh_type_var()),
        }
    }

    pub(super) fn is_slice_index(&self, index: &Expr) -> bool {
        match &index.kind {
            ExprKind::Slice { .. } => true,
            ExprKind::Tuple(items) => items.iter().any(|e| matches!(&e.kind, ExprKind::Slice { .. })),
            _ => false,
        }
    }

    pub(super) fn namedtuple_items(&self, ty: &Type) -> Option<Vec<Type>> {
        let Type::Record { name, fields } = self.subst.resolve_type(ty) else {
            return None;
        };
        self.class_infos.get(&name)
            .filter(|info| info.is_namedtuple)
            .map(|info| {
                if !info.field_order.is_empty() {
                    info.field_order.iter()
                        .filter_map(|field_name| {
                            info.fields.get(field_name).map(|field| field.ty.clone())
                        })
                        .collect()
                } else {
                    fields.into_iter()
                        .filter(|(field_name, _)| field_name != "__type_args__")
                        .map(|(_, field_ty)| field_ty)
                        .collect()
                }
            })
    }

    pub(super) fn infer_expr(&mut self, expr: &Expr) -> Result<Type, TypeError> {
        match &expr.kind {
            ExprKind::Int(value) => {
                let lit = LiteralValue::Int(*value);
                if self.expected_type_allows_literal(&lit) {
                    Ok(Type::Literal(lit))
                } else {
                    Ok(Type::Int)
                }
            }
            ExprKind::Float(_) => Ok(Type::Float),
            ExprKind::Str(value) => {
                let expected = self
                    .expected_type
                    .as_ref()
                    .map(|ty| self.subst.resolve_type(ty));
                if matches!(expected, Some(Type::LiteralString)) {
                    Ok(Type::LiteralString)
                } else if self.expected_type_allows_literal(&LiteralValue::Str(value.clone())) {
                    Ok(Type::Literal(LiteralValue::Str(value.clone())))
                } else {
                    Ok(Type::Str)
                }
            }
            ExprKind::Bytes(value) => {
                let lit = LiteralValue::Bytes(value.clone());
                if self.expected_type_allows_literal(&lit) {
                    Ok(Type::Literal(lit))
                } else {
                    Ok(Type::Bytes)
                }
            }
            ExprKind::Bool(value) => {
                let lit = LiteralValue::Bool(*value);
                if self.expected_type_allows_literal(&lit) {
                    Ok(Type::Literal(lit))
                } else {
                    Ok(Type::Bool)
                }
            }
            ExprKind::None => {
                if self.expected_type_allows_literal(&LiteralValue::None) {
                    Ok(Type::Literal(LiteralValue::None))
                } else {
                    Ok(Type::None)
                }
            }
            ExprKind::Ellipsis => Ok(Type::Unknown),

            ExprKind::Ident(name) => self.infer_ident_expr(name, expr.span),

            ExprKind::Member { obj, field } => {
                if let ExprKind::Ident(name) = &obj.kind
                    && self.unsupported_enum_factory_names.contains(name)
                {
                    self.errors.push(TypeError::other(
                        format!(
                            "cannot access attribute '{}' on Enum function-syntax result '{}'",
                            field, name
                        ),
                        expr.span,
                    ));
                }
                if let ExprKind::Ident(module_name) = &obj.kind
                    && let Some(path) = self.module_alias_paths.get(module_name).cloned()
                    && let Some(exports) = self.load_local_module_exports(&path)
                    && let Some(export) = exports.get(field)
                    && export.is_deprecated
                {
                    self.errors.push(TypeError::other(
                        format!("use of deprecated attribute '{}.{}'", module_name, field),
                        expr.span,
                    ));
                }
                if let ExprKind::Ident(name) = &obj.kind {
                    if self.is_class_symbol_name(name) {
                        if field == "__slots__" {
                            if self
                                .class_infos
                                .get(name)
                                .and_then(|info| info.slots.as_ref())
                                .is_some()
                            {
                                return Ok(Type::TupleVar(Box::new(Type::Str)));
                            }
                            return Err(TypeError::other(
                                format!("cannot access attribute '{}' on {}", field, name),
                                expr.span,
                            ));
                        }
                        if field == "__match_args__" {
                            if let Some(info) = self.class_infos.get(name) {
                                if info.dataclass_has_explicit_match_args
                                    || (info.is_dataclass && info.dataclass_match_args)
                                {
                                    return Ok(Type::TupleVar(Box::new(Type::Str)));
                                }
                            }
                            return Err(TypeError::other(
                                format!("cannot access attribute '{}' on {}", field, name),
                                expr.span,
                            ));
                        }
                        if let Some(class_info) = self.class_infos.get(name)
                            && class_info.is_enum
                            && let Some(member) = class_info.fields.get(field)
                            && matches!(
                                self.subst.resolve_type(&member.ty),
                                Type::Record { name: ref member_enum_name, .. } if member_enum_name == name
                            )
                        {
                            return Ok(member.ty.clone());
                        }
                    }
                }
                if let Some((class_name, _)) = self.class_symbol_expr_name(obj) {
                    if let Some(class_info) = self.class_infos.get(class_name)
                        && !class_info.is_enum
                        && !class_info.is_protocol
                        && !class_info.is_dataclass
                        && let Some(member) = self.lookup_class_field_member(class_name, field)
                        && member.defined_in == class_name
                        && !member.is_classvar
                        && !member.has_default
                    {
                        return Err(TypeError::other(
                            format!(
                                "cannot access attribute '{}' on class object (instance attribute)",
                                field
                            ),
                            expr.span,
                        ));
                    }
                }
                if let ExprKind::Ident(name) = &obj.kind {
                    if self.type_alias_defs.contains(name.as_str()) {
                        let is_dunder = field.starts_with("__") && field.ends_with("__");
                        if !is_dunder {
                            self.errors.push(TypeError::other(
                                format!("cannot access attribute '{}' on type alias '{}'", field, name),
                                expr.span,
                            ));
                        }
                    }
                }
                let obj_ty = self.infer_expr(obj)?;
                self.infer_member(&obj_ty, field, expr.span)
            }

            ExprKind::BinOp { op, left, right } => self.infer_binop(*op, left, right, expr.span),
            ExprKind::UnaryOp { op, operand } => self.infer_unaryop(*op, operand, expr.span),
            ExprKind::Call { func, args, kwargs } => self.infer_call(func, args, kwargs, expr.span),
            ExprKind::Index { obj, index } => self.infer_index_expr(expr, obj, index),

            ExprKind::Slice { start, stop, step } => {
                if let Some(s) = start {
                    self.infer_expr(s)?;
                }
                if let Some(s) = stop {
                    self.infer_expr(s)?;
                }
                if let Some(s) = step {
                    self.infer_expr(s)?;
                }
                Ok(Type::Record { name: "slice".to_string(), fields: vec![] })
            }

            ExprKind::Lambda { params, body } => self.infer_lambda(params, body, expr.span),

            ExprKind::List(elts) => {
                let expected_inner = match &self.expected_type {
                    Some(Type::List(inner)) => {
                        let resolved = self.subst.resolve_type(inner);
                        if matches!(resolved, Type::Unknown | Type::Var(_)) {
                            None
                        } else {
                            Some(resolved)
                        }
                    }
                    _ => None,
                };
                if elts.is_empty() {
                    if let Some(ref inner) = expected_inner {
                        Ok(Type::List(Box::new(inner.clone())))
                    } else {
                        Ok(Type::List(Box::new(Type::Var(self.fresh.fresh_type_var()))))
                    }
                } else if let Some(ref expected_el) = expected_inner {
                    for e in elts {
                        let saved_expected = self.expected_type.take();
                        self.expected_type = Some(expected_el.clone());
                        let t = self.infer_expr(e)?;
                        self.expected_type = saved_expected;
                        if !assignable::is_assignable(&t, expected_el, &self.subst, &self.hierarchy) {
                            let rt = self.subst.resolve_type(&t);
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(expected_el),
                                self.subst.display_type(&rt),
                                e.span,
                            ));
                        }
                    }
                    Ok(Type::List(Box::new(expected_el.clone())))
                } else {
                    let first = self.infer_expr(&elts[0])?;
                    let mut homogeneous = true;
                    for e in &elts[1..] {
                        let t = self.infer_expr(e)?;
                        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                        if u.unify(&first, &t, e.span).is_err() {
                            homogeneous = false;
                        }
                    }
                    if homogeneous {
                        Ok(Type::List(Box::new(first)))
                    } else {
                        Ok(Type::List(Box::new(Type::Unknown)))
                    }
                }
            }

            ExprKind::Tuple(elts) => {
                let types: Vec<Type> = elts
                    .iter()
                    .map(|e| self.infer_expr(e))
                    .collect::<Result<_, _>>()?;
                Ok(Type::Tuple(types))
            }

            ExprKind::Dict(pairs) => {
                if pairs.is_empty() {
                    Ok(Type::Dict(
                        Box::new(Type::Var(self.fresh.fresh_type_var())),
                        Box::new(Type::Var(self.fresh.fresh_type_var())),
                    ))
                } else {
                    let (k0, v0) = &pairs[0];
                    let kt = self.infer_expr(k0)?;
                    let vt = self.infer_expr(v0)?;
                    for (k, v) in &pairs[1..] {
                        let _ = self.infer_expr(k);
                        let _ = self.infer_expr(v);
                    }
                    Ok(Type::Dict(Box::new(kt), Box::new(vt)))
                }
            }

            ExprKind::DictComp { key, value, generators } => {
                self.env.push_scope();
                for comp in generators {
                    let iter_ty = self.infer_expr(&comp.iter)?;
                    let elem_ty = self.element_type(&iter_ty);
                    self.bind_pattern(&comp.target, &elem_ty, false);
                    for cond in &comp.conds {
                        self.infer_expr(cond)?;
                    }
                }
                let key_ty = self.infer_expr(key)?;
                let value_ty = self.infer_expr(value)?;
                self.env.pop_scope();
                Ok(Type::Dict(Box::new(key_ty), Box::new(value_ty)))
            }

            ExprKind::Set(elts) => {
                if elts.is_empty() {
                    Ok(Type::List(Box::new(Type::Var(self.fresh.fresh_type_var()))))
                } else {
                    let first = self.infer_expr(&elts[0])?;
                    for e in &elts[1..] {
                        let _ = self.infer_expr(e);
                    }
                    Ok(Type::List(Box::new(first)))
                }
            }

            ExprKind::ListComp { elt, generators } => {
                self.env.push_scope();
                for comp in generators {
                    let iter_ty = self.infer_expr(&comp.iter)?;
                    let elem_ty = self.element_type(&iter_ty);
                    self.bind_pattern(&comp.target, &elem_ty, false);
                    for cond in &comp.conds {
                        self.infer_expr(cond)?;
                    }
                }
                let elt_ty = self.infer_expr(elt)?;
                self.env.pop_scope();
                Ok(Type::List(Box::new(elt_ty)))
            }

            ExprKind::FString(parts) => {
                for part in parts {
                    match part {
                        FStringPart::Expr(e) | FStringPart::ExprWithSpec(e, _) => {
                            self.infer_expr(e)?;
                        }
                        _ => {}
                    }
                }
                Ok(Type::Str)
            }

            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                let _ = self.infer_expr(cond);

                let then_ty = self.infer_expr(then_expr)?;
                let else_ty = self.infer_expr(else_expr)?;
                let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
                if u.unify(&then_ty, &else_ty, expr.span).is_err() {
                    Ok(Type::Unknown)
                } else {
                    Ok(then_ty)
                }
            }

            ExprKind::Perform(inner) => {
                let ty = self.infer_expr(inner)?;
                Ok(ty)
            }

            ExprKind::Derivative { body, wrt } => {
                let _body_ty = self.infer_expr(body)?;
                let wrt_ty = self.infer_expr(wrt)?;
                Ok(wrt_ty)
            }

            ExprKind::Grad { func, wrt: _ } => {
                let _func_ty = self.infer_expr(func)?;
                Ok(Type::Var(self.fresh.fresh_type_var()))
            }

            ExprKind::Resume(value) => {
                let _val_ty = self.infer_expr(value)?;
                Ok(Type::Var(self.fresh.fresh_type_var()))
            }

            ExprKind::Await(inner) => self.infer_expr(inner),

            ExprKind::Yield(expr) => {
                if let Some(e) = expr {
                    let _ = self.infer_expr(e);
                }
                Ok(Type::Unknown)
            }

            ExprKind::YieldFrom(inner) => self.infer_expr(inner),
            ExprKind::Starred(inner) => self.infer_expr(inner),

            ExprKind::Walrus { target, value } => {
                let was_final = self.env.lookup(target).is_some_and(|b| b.is_final);
                if was_final {
                    self.errors.push(TypeError::other(
                        format!("cannot assign to Final variable '{}'", target),
                        expr.span,
                    ));
                }
                let ty = self.infer_expr(value)?;
                if !was_final {
                    self.env.bind(target.clone(), ty.clone(), false);
                }
                Ok(ty)
            }
        }
    }

    pub(super) fn synthesize_returned_callable_signature(
        &self,
        declared_params: &[Type],
        arg_exprs: &[Expr],
        ret_ty: &Type,
    ) -> Option<CallableSignature> {
        let mut bindings: HashMap<TypeVarId, Vec<CallableParam>> = HashMap::new();
        for (param_ty, arg_expr) in declared_params.iter().zip(arg_exprs.iter()) {
            let source_sig = self.callable_signature_from_expr(arg_expr)?;
            if !self.bind_paramspec_from_callable_signature(param_ty, &source_sig, &mut bindings) {
                return None;
            }
        }
        self.apply_paramspec_bindings_to_callable(ret_ty, &bindings)
    }

    pub(super) fn infer_expr_callable_signature(
        &self,
        expr: &Expr,
        value_ty: &Type,
    ) -> Option<CallableSignature> {
        match &expr.kind {
            ExprKind::Ident(_) => self.callable_signature_from_expr(expr),
            ExprKind::Member { .. } => self.callable_signature_from_plain_fun(value_ty),
            ExprKind::Call {
                func,
                args,
                kwargs: _,
            } => {
                let ExprKind::Ident(function_name) = &func.kind else {
                    return None;
                };
                let meta = self.function_meta.get(function_name)?;
                let binding = self.env.lookup(function_name)?;
                let Type::Fun {
                    params: declared_params,
                    ret,
                    ..
                } = self.subst.resolve_type(&binding.ty)
                else {
                    return None;
                };
                if meta.params.len() != declared_params.len() {
                    return None;
                }
                if !matches!(self.subst.resolve_type(value_ty), Type::Fun { .. }) {
                    return None;
                }
                self.synthesize_returned_callable_signature(&declared_params, args, ret.as_ref())
            }
            _ => self.callable_signature_from_plain_fun(value_ty),
        }
    }

    pub(super) fn function_ident_callable_mismatch(&self, value: &Expr, target_ty: &Type) -> bool {
        let ExprKind::Ident(function_name) = &value.kind else {
            return false;
        };
        let Some(target_sig) = self.callable_signature_from_plain_fun(target_ty) else {
            return false;
        };
        let Some(source_meta) = self.function_meta.get(function_name) else {
            return false;
        };
        let Some(binding) = self.env.lookup(function_name) else {
            return false;
        };
        let Some(source_sig) =
            self.callable_signature_from_fun(&binding.ty, source_meta, false)
        else {
            return false;
        };
        !self.callable_signature_subtype(&source_sig, &target_sig)
    }

    pub(super) fn check_callable_arg_paramspec_constraints(
        &mut self,
        declared_params: &[Type],
        arg_exprs: &[Expr],
        span: Span,
    ) {
        let mut bindings: HashMap<TypeVarId, Vec<CallableParam>> = HashMap::new();
        for (param_ty, arg_expr) in declared_params.iter().zip(arg_exprs.iter()) {
            let Some(source_sig) = self.callable_signature_from_expr(arg_expr) else {
                continue;
            };
            if !self.bind_paramspec_from_callable_signature(param_ty, &source_sig, &mut bindings) {
                self.errors.push(TypeError::other(
                    "callable argument is incompatible with ParamSpec-constrained parameter",
                    span,
                ));
                return;
            }
        }
    }

    pub(super) fn check_paramspec_forwarding_call_shape(
        &mut self,
        declared_params: &[Type],
        args: &[Expr],
        kwargs: &[(String, Expr)],
        span: Span,
    ) {
        let Some(Type::Var(paramspec_id)) = declared_params.last().map(|ty| self.subst.resolve_type(ty)) else {
            return;
        };
        if !self
            .type_var_defs
            .get(&paramspec_id)
            .is_some_and(|def| matches!(def.kind, TypeVarKind::ParamSpec))
        {
            return;
        }

        let prefix_len = declared_params.len().saturating_sub(1);
        let mut saw_forwarded_args = false;
        let mut saw_forwarded_kwargs = false;
        let mut leading_plain = 0usize;
        let mut plain_after_forwarded_args = false;

        for arg in args {
            match &arg.kind {
                ExprKind::Starred(inner) => {
                    if let ExprKind::Ident(name) = &inner.kind
                        && let Some(binding) = self.env.lookup(name)
                    {
                        match binding.param_kind {
                            Some(uir::ParamKind::Args) => {
                                saw_forwarded_args = true;
                            }
                            Some(uir::ParamKind::Kwargs) => {
                                self.errors.push(TypeError::other(
                                    "call does not match callable signature",
                                    span,
                                ));
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    if saw_forwarded_args {
                        plain_after_forwarded_args = true;
                    } else {
                        leading_plain += 1;
                    }
                }
            }
        }

        let mut has_named_prefix_args = false;
        for (name, expr) in kwargs {
            if name == "**" {
                if let ExprKind::Ident(binding_name) = &expr.kind
                    && let Some(binding) = self.env.lookup(binding_name)
                {
                    match binding.param_kind {
                        Some(uir::ParamKind::Kwargs) => {
                            saw_forwarded_kwargs = true;
                        }
                        Some(uir::ParamKind::Args) => {
                            self.errors.push(TypeError::other(
                                "call does not match callable signature",
                                span,
                            ));
                            return;
                        }
                        _ => {}
                    }
                }
            } else {
                has_named_prefix_args = true;
            }
        }

        if !(saw_forwarded_args || saw_forwarded_kwargs) {
            return;
        }

        if has_named_prefix_args
            || plain_after_forwarded_args
            || leading_plain != prefix_len
        {
            self.errors.push(TypeError::other(
                "call does not match callable signature",
                span,
            ));
        }
    }

    pub(super) fn check_direct_paramspec_forwarding_meta(
        &mut self,
        meta: &OverloadSigMeta,
        args: &[Expr],
        kwargs: &[(String, Expr)],
        span: Span,
    ) {
        let Some(args_index) = meta
            .params
            .iter()
            .position(|param| matches!(param.paramspec_component, Some(true)))
        else {
            return;
        };
        if !meta
            .params
            .get(args_index + 1)
            .is_some_and(|param| matches!(param.kind, uir::ParamKind::Kwargs) && matches!(param.paramspec_component, Some(false)))
        {
            return;
        }

        let prefix_len = args_index;
        let mut saw_forwarded_args = false;
        let mut saw_forwarded_kwargs = false;
        let mut leading_plain = 0usize;
        let mut plain_after_forwarded_args = false;

        for arg in args {
            match &arg.kind {
                ExprKind::Starred(inner) => {
                    if let ExprKind::Ident(name) = &inner.kind
                        && let Some(binding) = self.env.lookup(name)
                    {
                        match binding.param_kind {
                            Some(uir::ParamKind::Args) => saw_forwarded_args = true,
                            Some(uir::ParamKind::Kwargs) => {
                                self.errors.push(TypeError::other(
                                    "call does not match callable signature",
                                    span,
                                ));
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    if saw_forwarded_args {
                        plain_after_forwarded_args = true;
                    } else {
                        leading_plain += 1;
                    }
                }
            }
        }

        let mut has_named_prefix_args = false;
        for (name, expr) in kwargs {
            if name == "**" {
                if let ExprKind::Ident(binding_name) = &expr.kind
                    && let Some(binding) = self.env.lookup(binding_name)
                {
                    match binding.param_kind {
                        Some(uir::ParamKind::Kwargs) => saw_forwarded_kwargs = true,
                        Some(uir::ParamKind::Args) => {
                            self.errors.push(TypeError::other(
                                "call does not match callable signature",
                                span,
                            ));
                            return;
                        }
                        _ => {}
                    }
                }
            } else {
                has_named_prefix_args = true;
            }
        }

        if !(saw_forwarded_args || saw_forwarded_kwargs) {
            return;
        }

        if has_named_prefix_args || plain_after_forwarded_args || leading_plain != prefix_len {
            self.errors.push(TypeError::other(
                "call does not match callable signature",
                span,
            ));
        }
    }

    pub(super) fn check_binding_paramspec_forwarding(
        &mut self,
        binding: &env::Binding,
        args: &[Expr],
        kwargs: &[(String, Expr)],
        span: Span,
    ) {
        let Some(params) = binding.callable_params.as_ref() else {
            return;
        };
        let Some(args_index) = params
            .iter()
            .position(|param| {
                matches!(param.kind, uir::ParamKind::Args)
                    && matches!(param.paramspec_component, Some(true))
            })
        else {
            return;
        };
        if !params.get(args_index + 1).is_some_and(|param| {
            matches!(param.kind, uir::ParamKind::Kwargs)
                && matches!(param.paramspec_component, Some(false))
        }) {
            return;
        }

        let prefix_len = args_index;
        let mut saw_forwarded_args = false;
        let mut saw_forwarded_kwargs = false;
        let mut leading_plain = 0usize;
        let mut plain_after_forwarded_args = false;

        for arg in args {
            match &arg.kind {
                ExprKind::Starred(inner) => {
                    if let ExprKind::Ident(name) = &inner.kind
                        && let Some(binding) = self.env.lookup(name)
                    {
                        match binding.param_kind {
                            Some(uir::ParamKind::Args) => saw_forwarded_args = true,
                            Some(uir::ParamKind::Kwargs) => {
                                self.errors.push(TypeError::other(
                                    "call does not match callable signature",
                                    span,
                                ));
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    if saw_forwarded_args {
                        plain_after_forwarded_args = true;
                    } else {
                        leading_plain += 1;
                    }
                }
            }
        }

        let mut has_named_prefix_args = false;
        for (name, expr) in kwargs {
            if name == "**" {
                if let ExprKind::Ident(binding_name) = &expr.kind
                    && let Some(binding) = self.env.lookup(binding_name)
                {
                    match binding.param_kind {
                        Some(uir::ParamKind::Kwargs) => saw_forwarded_kwargs = true,
                        Some(uir::ParamKind::Args) => {
                            self.errors.push(TypeError::other(
                                "call does not match callable signature",
                                span,
                            ));
                            return;
                        }
                        _ => {}
                    }
                }
            } else {
                has_named_prefix_args = true;
            }
        }

        if !(saw_forwarded_args || saw_forwarded_kwargs) {
            return;
        }

        if has_named_prefix_args || plain_after_forwarded_args || leading_plain != prefix_len {
            self.errors.push(TypeError::other(
                "call does not match callable signature",
                span,
            ));
        }
    }

    pub(super) fn check_callable_signature_paramspec_forwarding(
        &mut self,
        sig: &CallableSignature,
        args: &[Expr],
        kwargs: &[(String, Expr)],
        span: Span,
    ) {
        let Some(args_index) = sig
            .params
            .iter()
            .position(|param| matches!(param.kind, ParamKind::Args))
        else {
            return;
        };
        let Some(kwargs_param) = sig.params.get(args_index + 1) else {
            return;
        };
        if !matches!(kwargs_param.kind, ParamKind::Kwargs) {
            return;
        }
        let (Type::Var(args_id), Type::Var(kwargs_id)) = (
            self.subst.resolve_type(&sig.params[args_index].ty),
            self.subst.resolve_type(&kwargs_param.ty),
        ) else {
            return;
        };
        if args_id != kwargs_id
            || !self
                .type_var_defs
                .get(&args_id)
                .is_some_and(|def| matches!(def.kind, TypeVarKind::ParamSpec))
        {
            return;
        }

        let prefix_len = args_index;
        let mut saw_forwarded_args = false;
        let mut saw_forwarded_kwargs = false;
        let mut leading_plain = 0usize;
        let mut plain_after_forwarded_args = false;

        for arg in args {
            match &arg.kind {
                ExprKind::Starred(inner) => {
                    if let ExprKind::Ident(name) = &inner.kind
                        && let Some(binding) = self.env.lookup(name)
                    {
                        match binding.param_kind {
                            Some(uir::ParamKind::Args) => saw_forwarded_args = true,
                            Some(uir::ParamKind::Kwargs) => {
                                self.errors.push(TypeError::other(
                                    "call does not match callable signature",
                                    span,
                                ));
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    if saw_forwarded_args {
                        plain_after_forwarded_args = true;
                    } else {
                        leading_plain += 1;
                    }
                }
            }
        }

        let mut has_named_prefix_args = false;
        for (name, expr) in kwargs {
            if name == "**" {
                if let ExprKind::Ident(binding_name) = &expr.kind
                    && let Some(binding) = self.env.lookup(binding_name)
                {
                    match binding.param_kind {
                        Some(uir::ParamKind::Kwargs) => saw_forwarded_kwargs = true,
                        Some(uir::ParamKind::Args) => {
                            self.errors.push(TypeError::other(
                                "call does not match callable signature",
                                span,
                            ));
                            return;
                        }
                        _ => {}
                    }
                }
            } else {
                has_named_prefix_args = true;
            }
        }

        if !(saw_forwarded_args || saw_forwarded_kwargs) {
            return;
        }

        if has_named_prefix_args || plain_after_forwarded_args || leading_plain != prefix_len {
            self.errors.push(TypeError::other(
                "call does not match callable signature",
                span,
            ));
        }
    }


    pub(super) fn infer_lambda(
        &mut self,
        params: &[Param],
        body: &Expr,
        _span: Span,
    ) -> Result<Type, TypeError> {
        let param_types: Vec<Type> = params
            .iter()
            .map(|p| {
                if let Some(annot) = &p.type_annot {
                    self.resolve_type_annot(annot).unwrap_or(Type::Unknown)
                } else {
                    Type::Var(self.fresh.fresh_type_var())
                }
            })
            .collect();

        self.env.push_scope();
        for (param, ty) in params.iter().zip(param_types.iter()) {
            self.bind_param(param, ty);
        }

        let effect = EffectRow::Var(self.fresh.fresh_effect_var());
        let saved = self.ambient_effect.take();
        self.ambient_effect = Some(effect.clone());

        let body_ty = self.infer_expr(body)?;

        self.ambient_effect = saved;
        self.env.pop_scope();

        Ok(Type::Fun {
            params: param_types,
            effect,
            ret: Box::new(body_ty),
        })
    }
}
