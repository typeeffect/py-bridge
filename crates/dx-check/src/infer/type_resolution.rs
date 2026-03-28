use super::*;

impl Checker {
    fn validate_alias_specialization_annots(
        &mut self,
        alias_name: &str,
        params: &[TypeVarDef],
        args: &[TypeAnnot],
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
                    let Some(arg_annot) = args.get(arg_index) else {
                        continue;
                    };
                    if matches!(arg_annot.kind, TypeAnnotKind::Unpack(_)) && !saw_typevartuple {
                        self.errors.push(TypeError::other(
                            format!(
                                "cannot unpack TypeVarTuple into regular type parameter '{}' for '{}'",
                                param_def.name, alias_name
                            ),
                            arg_annot.span,
                        ));
                        return;
                    }
                    arg_index += 1;
                }
            }
        }
    }

    fn expr_as_literal_value(&self, expr: &Expr) -> Result<Option<LiteralValue>, ()> {
        match &expr.kind {
            ExprKind::Int(n) => Ok(Some(LiteralValue::Int(*n))),
            ExprKind::Bool(b) => Ok(Some(LiteralValue::Bool(*b))),
            ExprKind::Str(s) => Ok(Some(LiteralValue::Str(s.clone()))),
            ExprKind::Bytes(value) => Ok(Some(LiteralValue::Bytes(value.clone()))),
            ExprKind::None => Ok(Some(LiteralValue::None)),
            ExprKind::Member { obj, field } => {
                if let ExprKind::Ident(enum_name) = &obj.kind
                    && let Some(class_info) = self.class_infos.get(enum_name)
                    && class_info.is_enum
                {
                    if let Some(member) = class_info.fields.get(field) {
                        return match self.subst.resolve_type(&member.ty) {
                            Type::Record { name, .. } if name == *enum_name => Ok(None),
                            _ => Err(()),
                        };
                    }
                    if class_info.methods.contains_key(field) {
                        return Err(());
                    }
                    return Err(());
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub(super) fn expr_as_type_reporting(&mut self, expr: &Expr) -> Option<Type> {
        if let ExprKind::Index { obj, index } = &expr.kind
            && matches!(&obj.kind, ExprKind::Ident(name) if self.canonical_typing_name(name) == "Literal")
        {
            let args: Vec<&Expr> = match &index.kind {
                ExprKind::Tuple(items) => items.iter().collect(),
                _ => vec![index.as_ref()],
            };
            if args.is_empty() {
                self.errors.push(TypeError::other("Literal requires at least one argument", expr.span));
                return Some(Type::Unknown);
            }
            let mut lit_types = Vec::new();
            for arg in args {
                if let ExprKind::Member { obj, field } = &arg.kind
                    && let ExprKind::Ident(enum_name) = &obj.kind
                    && let Some(class_info) = self.class_infos.get(enum_name)
                    && class_info.is_enum
                    && let Some(member) = class_info.fields.get(field)
                    && matches!(self.subst.resolve_type(&member.ty), Type::Record { name, .. } if name == *enum_name)
                {
                    if self.hierarchy.is_subclass(enum_name, "Flag")
                        || self.hierarchy.is_subclass(enum_name, "IntFlag")
                    {
                        lit_types.push(Type::ValueObject {
                            name: format!("{enum_name}.{field}"),
                            base: Box::new(member.ty.clone()),
                        });
                    } else {
                        lit_types.push(member.ty.clone());
                    }
                    continue;
                }
                match self.expr_as_literal_value(arg) {
                    Ok(Some(lit)) => lit_types.push(Type::Literal(lit)),
                    Ok(None) => lit_types.push(Type::Unknown),
                    Err(_) => self.errors.push(TypeError::other("invalid argument for Literal", arg.span)),
                }
            }
            let concrete: Vec<Type> = lit_types.into_iter().filter(|t| *t != Type::Unknown).collect();
            return Some(match concrete.len() {
                0 => Type::Unknown,
                1 => concrete.into_iter().next().unwrap(),
                _ => Type::Union(concrete),
            });
        }
        self.expr_as_type(expr)
    }

    pub(super) fn expr_as_type(&self, expr: &Expr) -> Option<Type> {
        match &expr.kind {
            ExprKind::Ident(name) => match name.as_str() {
                "int" => Some(Type::Int),
                "float" => Some(Type::Float),
                "complex" => Some(Type::Complex),
                "bool" => Some(Type::Bool),
                "str" => Some(Type::Str),
                "slice" => Some(Type::Record { name: "slice".to_string(), fields: vec![] }),
                "bytes" => Some(Type::Bytes),
                "type" | "Type" => Some(Type::TypeType(Box::new(Type::Any))),
                "Any" => Some(Type::Any),
                "Never" | "NoReturn" => Some(Type::Never),
                "None" | "NoneType" => Some(Type::None),
                other => {
                    if let Some(&(tv_id, _)) = self.type_vars.get(other) {
                        Some(Type::Var(tv_id))
                    } else {
                        self.type_alias_types
                            .get(other)
                            .cloned()
                            .or_else(|| self.nominal_record_type(other))
                    }
                }
            },
            ExprKind::None => Some(Type::None),
            ExprKind::Ellipsis => Some(Type::Unknown),
            ExprKind::Str(s) => self.parse_string_type_expr(s),
            ExprKind::Index { obj, index } => {
                if self.is_slice_index(index) {
                    return None;
                }
                if let ExprKind::Ident(name) = &obj.kind {
                    match self.canonical_typing_name(name) {
                        "list" => {
                            let inner = self.expr_as_type(index)?;
                            Some(Type::List(Box::new(inner)))
                        }
                        "dict" => {
                            if let ExprKind::Tuple(elts) = &index.kind {
                                if elts.len() == 2 {
                                    let k = self.expr_as_type(&elts[0])?;
                                    let v = self.expr_as_type(&elts[1])?;
                                    Some(Type::Dict(Box::new(k), Box::new(v)))
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        }
                        "tuple" => {
                            if let ExprKind::Tuple(elts) = &index.kind {
                                if elts.len() == 2 && matches!(elts[1].kind, ExprKind::Ellipsis) {
                                    let inner = self.expr_as_type(&elts[0])?;
                                    return Some(Type::TupleVar(Box::new(inner)));
                                }
                                let types: Option<Vec<Type>> =
                                    elts.iter().map(|e| self.expr_as_type(e)).collect();
                                Some(Type::Tuple(types?))
                            } else {
                                let inner = self.expr_as_type(index)?;
                                Some(Type::Tuple(vec![inner]))
                            }
                        }
                        "Optional" => {
                            let inner = self.expr_as_type(index)?;
                            Some(Type::Optional(Box::new(inner)))
                        }
                        "Annotated" => match &index.kind {
                            ExprKind::Tuple(elts) if !elts.is_empty() => self.expr_as_type(&elts[0]),
                            _ => self.expr_as_type(index),
                        },
                        "Literal" => match &index.kind {
                            ExprKind::Int(n) => Some(Type::Literal(LiteralValue::Int(*n))),
                            ExprKind::Bool(b) => Some(Type::Literal(LiteralValue::Bool(*b))),
                            ExprKind::Str(s) => Some(Type::Literal(LiteralValue::Str(s.clone()))),
                            ExprKind::None => Some(Type::Literal(LiteralValue::None)),
                            ExprKind::Member { obj, field } => {
                                if let ExprKind::Ident(enum_name) = &obj.kind
                                    && let Some(class_info) = self.class_infos.get(enum_name)
                                    && class_info.is_enum
                                {
                                    class_info.fields.get(field).and_then(|member| {
                                        match self.subst.resolve_type(&member.ty) {
                                            Type::Record { name, .. } if name == *enum_name => {
                                                Some(member.ty.clone())
                                            }
                                            _ => None,
                                        }
                                    })
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        },
                        "TypeForm" => {
                            let inner = self.expr_as_type(index)?;
                            Some(Type::TypeType(Box::new(inner)))
                        }
                        "type" | "Type" => {
                            let inner = self.expr_as_type(index)?;
                            Some(Type::TypeType(Box::new(inner)))
                        }
                        other if self.class_infos.contains_key(other) => {
                            let type_args = match &index.kind {
                                ExprKind::Tuple(elts) => {
                                    let types: Option<Vec<Type>> =
                                        elts.iter().map(|e| self.expr_as_type(e)).collect();
                                    types?
                                }
                                _ => vec![self.expr_as_type(index)?],
                            };
                            self.specialized_nominal_record_type(other, type_args)
                        }
                        other
                            if self
                                .type_defs
                                .get(other)
                                .is_some_and(|typedef| typedef.base_type.is_some()) =>
                        {
                            None
                        }
                        other if self.type_alias_types.contains_key(other) => {
                            let alias_ty = self.type_alias_types.get(other)?.clone();
                            match &index.kind {
                                ExprKind::None => self.specialize_type_alias(alias_ty, None),
                                ExprKind::Tuple(elts)
                                    if elts.len() == 1 && matches!(elts[0].kind, ExprKind::None) =>
                                {
                                    self.specialize_type_alias(alias_ty, None)
                                }
                                ExprKind::Tuple(elts) => {
                                    let type_args: Option<Vec<Type>> =
                                        elts.iter().map(|e| self.expr_as_type(e)).collect();
                                    let type_args = type_args?;
                                    self.specialize_type_alias_with_args(
                                        other,
                                        alias_ty.clone(),
                                        &type_args,
                                    )
                                    .or(Some(alias_ty))
                                }
                                _ => {
                                    let type_arg = self.expr_as_type(index)?;
                                    self.specialize_type_alias_with_args(
                                        other,
                                        alias_ty.clone(),
                                        &[type_arg.clone()],
                                    )
                                    .or_else(|| self.specialize_type_alias(alias_ty, Some(type_arg)))
                                }
                            }
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            }
            ExprKind::BinOp {
                op: BinOp::BitOr,
                left,
                right,
            } => {
                let l = self.expr_as_type(left)?;
                let r = self.expr_as_type(right)?;
                let mut members = Vec::new();
                match l {
                    Type::Union(ms) => members.extend(ms),
                    other => members.push(other),
                }
                match r {
                    Type::Union(ms) => members.extend(ms),
                    other => members.push(other),
                }
                let has_none = members.iter().any(|m| *m == Type::None);
                if has_none {
                    let non_none: Vec<Type> =
                        members.into_iter().filter(|m| *m != Type::None).collect();
                    match non_none.len() {
                        0 => Some(Type::None),
                        1 => Some(Type::Optional(Box::new(non_none.into_iter().next().unwrap()))),
                        _ => Some(Type::Optional(Box::new(Type::Union(non_none)))),
                    }
                } else {
                    Some(Type::Union(members))
                }
            }
            _ => None,
        }
    }

    pub(super) fn parse_string_type_expr(&self, s: &str) -> Option<Type> {
        crate::declare::parse_constructor_type_expr(s, "", &HashMap::new())
    }

    pub(super) fn resolve_string_type_annot(
        &mut self,
        text: &str,
        span: Span,
    ) -> Result<Type, TypeError> {
        let normalized = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let parse_src = if normalized.is_empty() {
            text.trim()
        } else {
            normalized.as_str()
        };
        let tokens = dx_parser::Lexer::new(parse_src, 0).tokenize();
        let mut parser = dx_parser::Parser::new(tokens);
        let Some(mut annot) = parser.parse_type_annot_fragment_complete() else {
            return Err(TypeError::other("invalid forward reference type expression", span));
        };
        self.normalize_forward_string_annot_aliases(&mut annot);
        if !self.forward_string_annot_is_valid(&annot) {
            return Err(TypeError::other("invalid forward reference type expression", span));
        }
        let resolved = self.resolve_type_annot(&annot)?;
        if matches!(resolved, Type::Unknown) && !self.forward_string_annot_allows_unknown(&annot, span)
        {
            return Err(TypeError::other("invalid forward reference type expression", span));
        }
        Ok(resolved)
    }

    pub(super) fn forward_string_annot_is_valid(&self, annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => !matches!(name.as_str(), "True" | "False" | "Optional"),
            TypeAnnotKind::StringExpr(_) => false,
            TypeAnnotKind::Subscript { name, args } => {
                let canonical_name = self.canonical_typing_name(name);
                if matches!(canonical_name, "ClassVar" | "Final") {
                    return false;
                }
                if canonical_name == "Literal" {
                    return args.iter().all(|arg| {
                        matches!(
                            arg.kind,
                            TypeAnnotKind::StringExpr(_)
                                | TypeAnnotKind::NatLit(_)
                                | TypeAnnotKind::IntLit(_)
                        ) || matches!(
                            &arg.kind,
                            TypeAnnotKind::Named(name)
                                if matches!(name.as_str(), "True" | "False" | "None")
                        )
                            || self.forward_string_annot_is_valid(arg)
                    });
                }
                args.iter().all(|arg| self.forward_string_annot_is_valid(arg))
            }
            TypeAnnotKind::Union(items) => {
                !items
                    .iter()
                    .any(|item| matches!(item.kind, TypeAnnotKind::StringExpr(_)))
                    && items.iter().all(|item| self.forward_string_annot_is_valid(item))
            }
            TypeAnnotKind::Optional(inner) => self.forward_string_annot_is_valid(inner),
            TypeAnnotKind::Callable { params, ret, .. } => {
                params.iter().all(|param| self.forward_string_annot_is_valid(param))
                    && self.forward_string_annot_is_valid(ret)
            }
            TypeAnnotKind::Unpack(inner) => self.forward_string_annot_is_valid(inner),
            TypeAnnotKind::Ellipsis => true,
            TypeAnnotKind::TypeList(_)
            | TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Unknown => false,
        }
    }

    pub(super) fn forward_string_annot_allows_unknown(
        &self,
        annot: &TypeAnnot,
        span: Span,
    ) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                if Self::annot_runtime_builtin_name(name)
                    || self.type_vars.contains_key(name.as_str())
                    || self.type_alias_types.contains_key(name)
                    || self.type_alias_defs.contains(name)
                    || self.nominal_record_type(name).is_some()
                    || self.qualified_safe_annotation_name_suffix(name).is_some()
                {
                    return true;
                }
                let runtime_binding = match (
                    self.lookup_annotation_runtime_name(name),
                    self.lookup_decl_annotation_runtime_name(name, span),
                ) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (None, None) => None,
                };
                match runtime_binding {
                    Some(true) => true,
                    Some(false) => false,
                    None => !self.in_class_body,
                }
            }
            TypeAnnotKind::Subscript { name, args } if name == "Literal" => {
                args.iter()
                    .all(|arg| self.forward_string_annot_allows_unknown(arg, span))
            }
            TypeAnnotKind::Subscript { name, args } => {
                let base = TypeAnnot {
                    kind: TypeAnnotKind::Named(name.clone()),
                    span: annot.span,
                };
                self.forward_string_annot_allows_unknown(&base, span)
                    && args
                        .iter()
                        .all(|arg| self.forward_string_annot_allows_unknown(arg, span))
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.forward_string_annot_allows_unknown(inner, span)
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                items.iter()
                    .all(|item| self.forward_string_annot_allows_unknown(item, span))
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                params
                    .iter()
                    .all(|param| self.forward_string_annot_allows_unknown(param, span))
                    && self.forward_string_annot_allows_unknown(ret, span)
            }
            TypeAnnotKind::Ellipsis => true,
            _ => false,
        }
    }

    fn normalize_forward_string_annot_aliases(&self, annot: &mut TypeAnnot) {
        match &mut annot.kind {
            TypeAnnotKind::Named(name) => {
                if let Some(rest) = self.qualified_safe_annotation_name_suffix(name) {
                    *name = self.canonical_typing_name(rest).to_string();
                }
            }
            TypeAnnotKind::Subscript { name, args } => {
                if let Some(rest) = self.qualified_safe_annotation_name_suffix(name) {
                    *name = self.canonical_typing_name(rest).to_string();
                }
                for arg in args {
                    self.normalize_forward_string_annot_aliases(arg);
                }
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                for item in items {
                    self.normalize_forward_string_annot_aliases(item);
                }
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.normalize_forward_string_annot_aliases(inner);
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                for param in params {
                    self.normalize_forward_string_annot_aliases(param);
                }
                self.normalize_forward_string_annot_aliases(ret);
            }
            TypeAnnotKind::StringExpr(_)
            | TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => {}
        }
    }

    pub(super) fn expr_as_type_form_value(&self, expr: &Expr) -> Option<Type> {
        self.expr_as_type(expr).map(|ty| match ty {
            Type::TypeType(inner) => *inner,
            other => other,
        })
    }

    pub(super) fn resolve_type_annot_reporting(&mut self, annot: &TypeAnnot) -> Type {
        match self.resolve_type_annot(annot) {
            Ok(ty) => ty,
            Err(err) => {
                self.errors.push(err);
                Type::Unknown
            }
        }
    }

    pub(super) fn resolve_class_specialization_args(
        &mut self,
        class_info: &ClassInfo,
        args: &[TypeAnnot],
    ) -> Result<Vec<Type>, TypeError> {
        let bare_unspecialized = args.is_empty();
        let required_prefix = class_info
            .type_params
            .iter()
            .take_while(|tp| tp.default.is_none())
            .count();
        let has_variadic = class_info
            .type_params
            .iter()
            .any(|tp| matches!(tp.kind, TypeVarKind::TypeVarTuple | TypeVarKind::ParamSpec));
        if !bare_unspecialized && !has_variadic && args.len() < required_prefix {
            self.errors.push(TypeError::other(
                format!("expected {} arguments to {}", required_prefix, class_info.name),
                args.last().map(|arg| arg.span).unwrap_or(args[0].span),
            ));
        }
        let mut resolved = Vec::new();
        let mut idx = 0usize;
        for (tp_index, tp) in class_info.type_params.iter().enumerate() {
            match tp.kind {
                TypeVarKind::ParamSpec => {
                    if idx >= args.len() {
                        resolved.push(
                            tp.default
                                .as_deref()
                                .cloned()
                                .unwrap_or_else(|| if bare_unspecialized { Type::Any } else { Type::Unknown })
                        );
                        continue;
                    }
                    let remaining = &args[idx..];
                    if remaining.len() == 1 {
                        match &remaining[0].kind {
                            TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis => {
                                resolved.push(Type::Unknown);
                            }
                            TypeAnnotKind::TypeList(items) => {
                                for item in items {
                                    resolved.push(self.resolve_type_annot(item)?);
                                }
                            }
                            TypeAnnotKind::Subscript { name, args } if name == "Concatenate" => {
                                for arg in args {
                                    if matches!(arg.kind, TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                                        resolved.push(Type::Unknown);
                                    } else {
                                        resolved.push(self.resolve_type_annot(arg)?);
                                    }
                                }
                            }
                            _ => {
                                let ty = self.resolve_type_annot(&remaining[0])?;
                                match ty {
                                    Type::Tuple(items) => resolved.extend(items),
                                    other => resolved.push(other),
                                }
                            }
                        }
                    } else {
                        for arg in remaining {
                            if matches!(arg.kind, TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                                resolved.push(Type::Unknown);
                            } else {
                                resolved.push(self.resolve_type_annot(arg)?);
                            }
                        }
                    }
                    idx = args.len();
                }
                TypeVarKind::TypeVarTuple => {
                    let trailing_non_variadic = class_info.type_params[tp_index + 1..]
                        .iter()
                        .filter(|tp| !matches!(tp.kind, TypeVarKind::TypeVarTuple))
                        .count();
                    if idx > args.len().saturating_sub(trailing_non_variadic) {
                        resolved.push(
                            tp.default
                                .as_deref()
                                .cloned()
                                .unwrap_or_else(|| Type::Tuple(Vec::new()))
                        );
                        continue;
                    }
                    let end = args.len().saturating_sub(trailing_non_variadic);
                    let remaining = &args[idx..end];
                    if remaining.len() == 1 {
                        let arg = &remaining[0];
                        if matches!(arg.kind, TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                            resolved.push(Type::Unknown);
                        } else {
                            let ty = self.resolve_type_annot(arg)?;
                            match ty {
                                Type::Var(id)
                                    if self.type_var_defs.get(&id).is_some_and(|tv| matches!(tv.kind, TypeVarKind::TypeVarTuple)) =>
                                {
                                    resolved.push(Type::TupleShape(TupleShape {
                                        prefix: Vec::new(),
                                        middle: Some(TupleMiddle::TypeVarTuple(id)),
                                        suffix: Vec::new(),
                                    }));
                                }
                                Type::Tuple(_) | Type::TupleVar(_) | Type::TupleShape(_) => resolved.push(ty),
                                other => resolved.push(Type::Tuple(vec![other])),
                            }
                        }
                    } else {
                        let mut items = Vec::with_capacity(remaining.len());
                        for arg in remaining {
                            if matches!(arg.kind, TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                                items.push(Type::Unknown);
                            } else {
                                items.push(self.resolve_type_annot(arg)?);
                            }
                        }
                        resolved.push(Type::Tuple(items));
                    }
                    idx = end;
                }
                _ => {
                    let Some(arg) = args.get(idx) else {
                        resolved.push(
                            tp.default
                                .as_deref()
                                .cloned()
                                .unwrap_or_else(|| if bare_unspecialized { Type::Any } else { Type::Unknown })
                        );
                        continue;
                    };
                    if matches!(arg.kind, TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                        resolved.push(Type::Unknown);
                    } else {
                        resolved.push(self.resolve_type_annot(arg)?);
                    }
                    idx += 1;
                }
            }
        }
        if !has_variadic && idx < args.len() {
            self.errors.push(TypeError::other(
                format!(
                    "too many type arguments for '{}' (expected {}, got {})",
                    class_info.name,
                    class_info.type_params.len(),
                    args.len()
                ),
                args[idx].span,
            ));
        }
        Ok(resolved)
    }

    pub(super) fn metatype_arg_is_valid(annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                !matches!(
                    name.as_str(),
                    "Callable"
                        | "Final"
                        | "ClassVar"
                        | "Literal"
                        | "Annotated"
                        | "Required"
                        | "NotRequired"
                        | "ReadOnly"
                        | "TypeGuard"
                        | "TypeIs"
                        | "Unpack"
                )
            }
            TypeAnnotKind::StringExpr(text) => crate::declare::parse_constructor_type_expr(text, "", &HashMap::new()).is_some(),
            TypeAnnotKind::Subscript { name, args } => {
                if matches!(
                    name.as_str(),
                    "Callable"
                        | "Final"
                        | "ClassVar"
                        | "Literal"
                        | "Annotated"
                        | "Required"
                        | "NotRequired"
                        | "ReadOnly"
                        | "TypeGuard"
                        | "TypeIs"
                        | "Unpack"
                ) {
                    return false;
                }
                args.iter().all(Self::metatype_arg_is_valid)
            }
            TypeAnnotKind::Callable { .. } => false,
            TypeAnnotKind::Union(types) => types.iter().all(Self::metatype_arg_is_valid),
            TypeAnnotKind::Unpack(inner) => Self::metatype_arg_is_valid(inner),
            TypeAnnotKind::TypeList(items) => items.iter().all(Self::metatype_arg_is_valid),
            _ => true,
        }
    }

    pub(super) fn normalize_tuple_type(
        prefix: Vec<Type>,
        middle: Option<TupleMiddle>,
        suffix: Vec<Type>,
    ) -> Type {
        match middle {
            None => {
                let mut items = prefix;
                items.extend(suffix);
                Type::Tuple(items)
            }
            Some(TupleMiddle::Unbounded(inner)) if prefix.is_empty() && suffix.is_empty() => {
                Type::TupleVar(inner)
            }
            Some(middle) => Type::TupleShape(TupleShape { prefix, middle: Some(middle), suffix }),
        }
    }

    pub(super) fn resolve_tuple_annotation(&mut self, args: &[TypeAnnot], span: Span) -> Result<Type, TypeError> {
        if args.len() == 1 && matches!(args[0].kind, TypeAnnotKind::TypeList(ref items) if items.is_empty()) {
            return Ok(Type::Tuple(Vec::new()));
        }

        let mut prefix = Vec::new();
        let mut suffix = Vec::new();
        let mut middle: Option<TupleMiddle> = None;
        let mut idx = 0usize;

        while idx < args.len() {
            let arg = &args[idx];
            match &arg.kind {
                TypeAnnotKind::Ellipsis => {
                    self.errors.push(TypeError::other("invalid tuple type form", span));
                    idx += 1;
                }
                TypeAnnotKind::Unpack(inner) => {
                    let unpacked = self.resolve_type_annot(inner)?;
                    match self.subst.resolve_type(&unpacked) {
                        Type::Tuple(items) => {
                            if middle.is_some() { suffix.extend(items); } else { prefix.extend(items); }
                        }
                        Type::TupleVar(inner_ty) => {
                            if middle.is_some() {
                                self.errors.push(TypeError::other("tuple type may contain at most one unbounded unpack", span));
                                self.errors.push(TypeError::other("tuple type may contain at most one unbounded unpack", inner.span));
                            } else {
                                middle = Some(TupleMiddle::Unbounded(inner_ty));
                            }
                        }
                        Type::TupleShape(shape) => {
                            let TupleShape { prefix: unpack_prefix, middle: unpack_middle, suffix: unpack_suffix } = shape;
                            if let Some(existing_middle) = middle.take() {
                                middle = Some(existing_middle);
                                self.errors.push(TypeError::other("tuple type may contain at most one unbounded unpack", span));
                                self.errors.push(TypeError::other("tuple type may contain at most one unbounded unpack", inner.span));
                            } else {
                                prefix.extend(unpack_prefix);
                                middle = unpack_middle;
                                suffix.extend(unpack_suffix);
                            }
                        }
                        Type::Var(id) if self.type_var_defs.get(&id).is_some_and(|tv| matches!(tv.kind, TypeVarKind::TypeVarTuple)) => {
                            if middle.is_some() {
                                self.errors.push(TypeError::other("tuple type may contain at most one unbounded unpack", span));
                                self.errors.push(TypeError::other("tuple type may contain at most one unbounded unpack", inner.span));
                            } else {
                                middle = Some(TupleMiddle::TypeVarTuple(id));
                            }
                        }
                        _ => {
                            self.errors.push(TypeError::other(
                                "tuple unpack target must be another tuple or TypeVarTuple",
                                inner.span,
                            ));
                        }
                    }
                    idx += 1;
                }
                _ if idx + 1 < args.len() && matches!(args[idx + 1].kind, TypeAnnotKind::Ellipsis) => {
                    if middle.is_some() || idx != 0 || idx + 2 != args.len() {
                        self.errors.push(TypeError::other("invalid tuple type form", span));
                        idx += 2;
                        continue;
                    }
                    let inner = self.resolve_type_annot(arg)?;
                    middle = Some(TupleMiddle::Unbounded(Box::new(inner)));
                    idx += 2;
                }
                _ => {
                    let item = self.resolve_type_annot(arg)?;
                    if middle.is_some() { suffix.push(item); } else { prefix.push(item); }
                    idx += 1;
                }
            }
        }

        Ok(Self::normalize_tuple_type(prefix, middle, suffix))
    }

    pub(super) fn resolve_type_annot(&mut self, annot: &TypeAnnot) -> Result<Type, TypeError> {
        fn resolve_callable_param_annots(
            this: &mut Checker,
            params: &[TypeAnnot],
        ) -> Result<Vec<Type>, TypeError> {
            if params.len() == 1 {
                match &params[0].kind {
                    TypeAnnotKind::TypeList(items) => {
                        return items.iter().map(|item| this.resolve_type_annot(item)).collect();
                    }
                    TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis => return Ok(vec![Type::Unknown]),
                    TypeAnnotKind::Named(name)
                        if this
                            .type_vars
                            .get(name)
                            .is_some_and(|(_, kind)| matches!(kind, TypeVarKind::ParamSpec)) =>
                    {
                        return Ok(vec![this.resolve_type_annot(&params[0])?]);
                    }
                    TypeAnnotKind::Subscript { name, args } if name == "Concatenate" && !args.is_empty() => {
                        let mut resolved = Vec::new();
                        for arg in args {
                            if matches!(&arg.kind, TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                                resolved.push(Type::Unknown);
                            } else {
                                resolved.push(this.resolve_type_annot(arg)?);
                            }
                        }
                        return Ok(resolved);
                    }
                    _ => {}
                }
            }
            params.iter().map(|p| this.resolve_type_annot(p)).collect()
        }

        match &annot.kind {
            TypeAnnotKind::Named(name) => Ok(match self.canonical_typing_name(name) {
                "Generic" => {
                    self.errors.push(TypeError::other(
                        "Generic is only valid as a base class",
                        annot.span,
                    ));
                    Type::Unknown
                }
                "int" => Type::Int,
                "float" => Type::Float,
                "complex" => Type::Complex,
                "bool" => Type::Bool,
                "str" => Type::Str,
                "slice" => Type::Record { name: "slice".to_string(), fields: vec![] },
                "None" | "NoneType" => Type::None,
                "bytes" => Type::Bytes,
                "Any" => Type::Any,
                "Never" | "NoReturn" => Type::Never,
                "LiteralString" => Type::LiteralString,
                "Literal" => {
                    self.errors.push(TypeError::other(
                        "Literal requires at least one argument",
                        annot.span,
                    ));
                    Type::Unknown
                }
                "object" => Type::Record { name: "object".to_string(), fields: vec![] },
                "type" | "Type" => Type::TypeType(Box::new(Type::Any)),
                "TypeForm" => Type::TypeType(Box::new(Type::Any)),
                other => {
                    if let Some(alias_ty) = self.type_alias_types.get(other) {
                        return Ok(alias_ty.clone());
                    }
                    if let Some(&(tv_id, _kind)) = self.type_vars.get(other) {
                        Type::Var(tv_id)
                    } else if let Some(record_ty) = self.nominal_record_type(other) {
                        record_ty
                    } else if other.len() == 1 && other.chars().next().unwrap().is_lowercase() {
                        Type::Var(self.fresh.fresh_type_var())
                    } else {
                        Type::Unknown
                    }
                }
            }),
            TypeAnnotKind::StringExpr(text) => self.resolve_string_type_annot(text, annot.span),
            TypeAnnotKind::Subscript { name, args } => {
                let canonical_name = self.canonical_typing_name(name).to_string();
                if matches!(canonical_name.as_str(),
                    "list" | "List" | "dict" | "Dict" | "tuple" | "Tuple" |
                    "set" | "Set" | "frozenset" | "FrozenSet" |
                    "Sequence" | "Iterable" | "Iterator" |
                    "Deque" | "deque" | "MutableSequence" | "MutableSet"
                ) {
                    for arg in args {
                        if Self::annot_contains_final(arg) {
                            self.errors.push(TypeError::other("Final cannot be used inside a container type", arg.span));
                        }
                        if Self::annot_contains_classvar(arg) {
                            self.errors.push(TypeError::other("ClassVar cannot be nested inside a container type", arg.span));
                        }
                    }
                }
                match canonical_name.as_str() {
                    "Generic" => {
                        self.errors.push(TypeError::other(
                            "Generic is only valid as a base class",
                            annot.span,
                        ));
                        Ok(Type::Unknown)
                    }
                    "list" if args.len() == 1 => {
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(Type::List(Box::new(inner)))
                    }
                    "dict" if args.len() == 2 => {
                        let k = self.resolve_type_annot(&args[0])?;
                        let v = self.resolve_type_annot(&args[1])?;
                        Ok(Type::Dict(Box::new(k), Box::new(v)))
                    }
                    "Mapping" | "MutableMapping" if args.len() == 2 => {
                        let k = self.resolve_type_annot(&args[0])?;
                        let v = self.resolve_type_annot(&args[1])?;
                        Ok(Type::Mapping(Box::new(k), Box::new(v)))
                    }
                    "tuple" => self.resolve_tuple_annotation(args, annot.span),
                    "Optional" if args.len() == 1 => {
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(Type::Optional(Box::new(inner)))
                    }
                    "Tensor" => {
                        let dims: Vec<NatType> = args.iter().map(|a| self.resolve_nat_annot(a)).collect::<Result<_, _>>()?;
                        Ok(Type::Tensor(dims))
                    }
                    "Union" => {
                        let annot = TypeAnnot { kind: TypeAnnotKind::Union(args.clone()), span: annot.span };
                        self.resolve_type_annot(&annot)
                    }
                    "Callable" if args.len() == 2 => {
                        let params_valid = match &args[0].kind {
                            TypeAnnotKind::TypeList(_)
                            | TypeAnnotKind::Unknown
                            | TypeAnnotKind::Ellipsis
                            | TypeAnnotKind::Named(_) => true,
                            TypeAnnotKind::Subscript { name, .. } => name == "Concatenate",
                            _ => false,
                        };
                        if !params_valid
                            || matches!(&args[0].kind, TypeAnnotKind::TypeList(items)
                                if items.iter().any(|item| matches!(item.kind, TypeAnnotKind::Ellipsis)))
                        {
                            self.errors.push(TypeError::other("invalid Callable parameter list", args[0].span));
                        }
                        if !matches!(&args[0].kind, TypeAnnotKind::TypeList(_) | TypeAnnotKind::Unknown | TypeAnnotKind::Ellipsis) {
                            self.validate_callable_paramspec_binder(&args[0]);
                        }
                        let param_types = resolve_callable_param_annots(self, &args[..1])?;
                        if matches!(&args[1].kind, TypeAnnotKind::TypeList(_)) {
                            self.errors.push(TypeError::other("invalid Callable return type", args[1].span));
                        }
                        let ret_ty = self.resolve_type_annot(&args[1])?;
                        Ok(Type::Fun {
                            params: param_types,
                            effect: EffectRow::Var(self.fresh.fresh_effect_var()),
                            ret: Box::new(ret_ty),
                        })
                    }
                    "Callable" => {
                        self.errors.push(TypeError::other("invalid Callable type", annot.span));
                        Ok(Type::Unknown)
                    }
                    "Final" if args.len() > 1 => {
                        self.errors.push(TypeError::other("Final accepts at most one type argument", annot.span));
                        self.resolve_type_annot(&args[0])
                    }
                    name if self.classvar_names.contains(name) && args.len() > 1 => {
                        self.errors.push(TypeError::other("ClassVar accepts at most one type argument", annot.span));
                        self.resolve_type_annot(&args[0])
                    }
                    name if self.classvar_names.contains(name) && args.len() == 1 => {
                        if matches!(
                            args[0].kind,
                            TypeAnnotKind::Unknown
                                | TypeAnnotKind::NatLit(_)
                                | TypeAnnotKind::NatBinOp { .. }
                                | TypeAnnotKind::TypeList(_)
                        ) {
                            self.errors.push(TypeError::other("invalid type expression", args[0].span));
                        }
                        if self.annot_contains_typevar(&args[0])
                            || self.annot_contains_type_params_in_current_scope(&args[0])
                        {
                            self.errors.push(TypeError::other("ClassVar cannot contain type variables", args[0].span));
                        }
                        if matches!(&args[0].kind, TypeAnnotKind::Named(n) if n == "Final") {
                            self.errors.push(TypeError::other("Final cannot be nested inside ClassVar", annot.span));
                        }
                        let inner = self.resolve_type_annot(&args[0])?;
                        let typevartuple_ids = self
                            .type_var_defs
                            .iter()
                            .filter_map(|(id, tv)| {
                                matches!(tv.kind, TypeVarKind::TypeVarTuple).then_some(*id)
                            })
                            .collect();
                        if Self::type_contains_type_var_ids(&inner, &typevartuple_ids) {
                            self.errors.push(TypeError::other("ClassVar cannot contain type variables", args[0].span));
                        }
                        if matches!(self.subst.resolve_type(&inner), Type::Unknown)
                            && matches!(&args[0].kind, TypeAnnotKind::Named(_))
                        {
                            self.errors.push(TypeError::other("invalid type expression", args[0].span));
                        }
                        Ok(inner)
                    }
                    "Final" if args.len() == 1 => {
                        let is_classvar = matches!(&args[0].kind, TypeAnnotKind::Named(n) if n == "ClassVar")
                            || matches!(&args[0].kind, TypeAnnotKind::Subscript { name, .. } if name == "ClassVar");
                        if is_classvar {
                            self.errors.push(TypeError::other("ClassVar cannot be nested inside Final", annot.span));
                        }
                        self.resolve_type_annot(&args[0])
                    }
                    "Type" | "type" if args.len() != 1 => {
                        self.errors.push(TypeError::other("type accepts exactly one type argument", annot.span));
                        if let Some(first) = args.first() {
                            if Self::metatype_arg_is_valid(first) {
                                let inner = self.resolve_type_annot(first)?;
                                Ok(Type::TypeType(Box::new(inner)))
                            } else {
                                Ok(Type::TypeType(Box::new(Type::Any)))
                            }
                        } else {
                            Ok(Type::TypeType(Box::new(Type::Any)))
                        }
                    }
                    "Type" | "type" if args.len() == 1 => {
                        if !Self::metatype_arg_is_valid(&args[0]) {
                            self.errors.push(TypeError::other(
                                "special typing constructs are not allowed in type[]",
                                args[0].span,
                            ));
                            Ok(Type::TypeType(Box::new(Type::Any)))
                        } else if matches!(&args[0].kind, TypeAnnotKind::Named(name) if name == "object") {
                            Ok(Type::TypeType(Box::new(Type::Record { name: "object".to_string(), fields: vec![] })))
                        } else {
                            let inner = self.resolve_type_annot(&args[0])?;
                            Ok(Type::TypeType(Box::new(inner)))
                        }
                    }
                    "TypeForm" if args.len() != 1 => {
                        self.errors.push(TypeError::other("TypeForm accepts at most one type argument", annot.span));
                        Ok(Type::TypeType(Box::new(Type::Any)))
                    }
                    "TypeForm" if args.len() == 1 => {
                        if !Self::metatype_arg_is_valid(&args[0]) {
                            self.errors.push(TypeError::other(
                                "special typing constructs are not allowed in TypeForm[]",
                                args[0].span,
                            ));
                            Ok(Type::TypeType(Box::new(Type::Any)))
                        } else {
                            let inner = self.resolve_type_annot(&args[0])?;
                            Ok(Type::TypeType(Box::new(inner)))
                        }
                    }
                    "Set" | "set" if args.len() == 1 => {
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(Type::Set(Box::new(inner)))
                    }
                    "FrozenSet" | "frozenset" if args.len() == 1 => {
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(Type::FrozenSet(Box::new(inner)))
                    }
                    "Sequence" | "Iterable" | "Iterator" if args.len() == 1 => {
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(Type::List(Box::new(inner)))
                    }
                    "TypeGuard" if args.len() == 1 => {
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(Type::TypeGuard(Box::new(inner)))
                    }
                    "TypeIs" if args.len() == 1 => {
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(Type::TypeIs(Box::new(inner)))
                    }
                    "Generator" if args.len() >= 1 => Ok(Type::Unknown),
                    "Literal" => {
                        if args.is_empty() {
                            self.errors.push(TypeError::other("Literal requires at least one argument", annot.span));
                            return Ok(Type::Unknown);
                        }
                        let mut lit_types = Vec::new();
                        for arg in args {
                            if let TypeAnnotKind::Named(name) = &arg.kind
                                && let Some(member_ty) = self.literal_named_enum_member_type(name)
                            {
                                lit_types.push(member_ty);
                                continue;
                            }
                            match self.validate_literal_arg(arg) {
                                Ok(Some(lit)) => lit_types.push(Type::Literal(lit)),
                                Ok(None) => lit_types.push(Type::Unknown),
                                Err(_) => {
                                    self.errors.push(TypeError::other("invalid argument for Literal", arg.span));
                                }
                            }
                        }
                        let concrete: Vec<Type> = lit_types.into_iter().filter(|t| *t != Type::Unknown).collect();
                        match concrete.len() {
                            0 => Ok(Type::Unknown),
                            1 => Ok(concrete.into_iter().next().unwrap()),
                            _ => Ok(Type::Union(concrete)),
                        }
                    }
                    "Annotated" => {
                        if args.is_empty() {
                            self.errors.push(TypeError::other("Annotated requires at least two arguments", annot.span));
                            return Ok(Type::Unknown);
                        }
                        if args.len() == 1 {
                            self.errors.push(TypeError::other("Annotated requires at least two arguments", annot.span));
                        }
                        if !self.annotated_type_arg_is_valid(&args[0]) {
                            self.errors.push(TypeError::other("invalid type expression", args[0].span));
                            return Ok(Type::Unknown);
                        }
                        let inner = self.resolve_type_annot(&args[0])?;
                        Ok(inner)
                    }
                    "Required" | "NotRequired" | "ReadOnly" if args.len() == 1 => {
                        self.resolve_type_annot(&args[0])
                    }
                    _ => {
                        if let Some(class_info) = self.class_infos.get(name.as_str()).cloned() {
                            let type_args = self.resolve_class_specialization_args(&class_info, args)?;
                            if let Some(record_ty) = self.specialized_nominal_record_type(name, type_args) {
                                return Ok(record_ty);
                            }
                        }
                        if self.type_defs.get(name.as_str()).is_some_and(|typedef| typedef.base_type.is_some()) {
                            self.errors.push(TypeError::other(
                                format!("NewType '{}' is not generic and cannot be parameterized", name),
                                annot.span,
                            ));
                            return Ok(Type::Unknown);
                        }
                        if let Some(alias_ty) = self.type_alias_types.get(name.as_str()).cloned() {
                            if self.specialized_aliases.contains(name.as_str()) && !args.is_empty() {
                                self.errors.push(TypeError::other(
                                    format!("type '{}' is not generic and cannot be parameterized", name),
                                    annot.span,
                                ));
                                return Ok(Type::Unknown);
                            }
                            if let Some(&expected) = self.generic_param_count.get(name.as_str()) {
                                let got = args.len();
                                if expected > 0 && got > expected {
                                    self.errors.push(TypeError::other(
                                        format!("too many type arguments for '{}' (expected {}, got {})", name, expected, got),
                                        annot.span,
                                    ));
                                    return Ok(Type::Unknown);
                                }
                            }
                            if let Some(params) = self.alias_type_params.get(name.as_str()).cloned() {
                                self.validate_alias_specialization_annots(name, &params, args, annot.span);
                                let mut arg_index = 0usize;
                                for param_def in &params {
                                    if arg_index >= args.len() { break; }
                                    if matches!(param_def.kind, TypeVarKind::ParamSpec) {
                                        self.validate_paramspec_alias_specialization(&args[arg_index..arg_index + 1], annot.span);
                                        arg_index += 1;
                                        continue;
                                    }
                                    let arg_annot = &args[arg_index];
                                    if let Some(bound) = &param_def.upper_bound {
                                        let actual = self.resolve_type_annot(arg_annot).unwrap_or(Type::Unknown);
                                        let actual_resolved = self.subst.resolve_type(&actual);
                                        let bound_resolved = self.subst.resolve_type(bound);
                                        if !assignable::is_assignable(
                                            &actual_resolved,
                                            &bound_resolved,
                                            &self.subst,
                                            &self.hierarchy,
                                        ) {
                                            self.errors.push(TypeError::mismatch(
                                                self.subst.display_type(&bound_resolved),
                                                self.subst.display_type(&actual_resolved),
                                                annot.span,
                                            ));
                                            return Ok(Type::Unknown);
                                        }
                                    }
                                    arg_index += 1;
                                }
                            }
                            let replacement = if args.len() == 1 && matches!(args[0].kind, TypeAnnotKind::Unknown) {
                                None
                            } else if args.len() == 1 {
                                Some(self.resolve_type_annot(&args[0]).unwrap_or(Type::Unknown))
                            } else {
                                Some(Type::Unknown)
                            };
                            return self
                                .specialize_type_alias(alias_ty, replacement)
                                .ok_or_else(|| TypeError::other("invalid type alias specialization", annot.span));
                        }
                        if self.specialized_aliases.contains(name.as_str()) {
                            self.errors.push(TypeError::other(
                                format!("type '{}' is not generic and cannot be parameterized", name),
                                annot.span,
                            ));
                        }
                        if let Some(&expected) = self.generic_param_count.get(name.as_str()) {
                            let got = args.len();
                            if got > expected && expected > 0 {
                                self.errors.push(TypeError::other(
                                    format!("too many type arguments for '{}' (expected {}, got {})", name, expected, got),
                                    annot.span,
                                ));
                            }
                        }
                        Ok(Type::Unknown)
                    }
                }
            }
            TypeAnnotKind::NatLit(n) => Ok(Type::Tensor(vec![NatType::Lit(*n)])),
            TypeAnnotKind::IntLit(_) | TypeAnnotKind::Invalid => Ok(Type::Unknown),
            TypeAnnotKind::NatBinOp { op, left, right } => {
                let l = self.resolve_nat_annot(left)?;
                let r = self.resolve_nat_annot(right)?;
                let nat = match op {
                    NatOp::Add => NatType::Add(Box::new(l), Box::new(r)),
                    NatOp::Mul => NatType::Mul(Box::new(l), Box::new(r)),
                };
                Ok(Type::Tensor(vec![nat]))
            }
            TypeAnnotKind::Union(types) => {
                if types.iter().any(|ty| matches!(ty.kind, TypeAnnotKind::StringExpr(_))) {
                    return Err(TypeError::other("invalid forward reference type expression", annot.span));
                }
                if types.is_empty() {
                    return Ok(Type::Unknown);
                }
                if types.len() == 2 {
                    let is_none = |t: &TypeAnnot| matches!(&t.kind, TypeAnnotKind::Named(n) if n == "None");
                    if is_none(&types[1]) {
                        let inner = self.resolve_type_annot(&types[0])?;
                        return Ok(Type::Optional(Box::new(inner)));
                    }
                    if is_none(&types[0]) {
                        let inner = self.resolve_type_annot(&types[1])?;
                        return Ok(Type::Optional(Box::new(inner)));
                    }
                }
                let resolved: Vec<Type> = types.iter().map(|t| self.resolve_type_annot(t).unwrap_or(Type::Unknown)).collect();
                let concrete: Vec<Type> = resolved.into_iter().filter(|t| *t != Type::Unknown).collect();
                match concrete.len() {
                    0 => Ok(Type::Unknown),
                    1 => Ok(concrete.into_iter().next().unwrap()),
                    _ => Ok(Type::Union(concrete)),
                }
            }
            TypeAnnotKind::Optional(inner) => {
                let t = self.resolve_type_annot(inner)?;
                Ok(Type::Optional(Box::new(t)))
            }
            TypeAnnotKind::Callable { params, ret, syntax } => {
                let param_types = resolve_callable_param_annots(self, params)?;
                if matches!(syntax, CallableSyntax::ParamSpec) {
                    if let Some(param) = params.first() {
                        self.validate_callable_paramspec_binder(param);
                    }
                }
                if matches!(syntax, CallableSyntax::ParamList)
                    && params.iter().any(|param| matches!(param.kind, TypeAnnotKind::Ellipsis))
                {
                    self.errors.push(TypeError::other("invalid Callable parameter list", annot.span));
                }
                if matches!(ret.kind, TypeAnnotKind::Unknown) {
                    self.errors.push(TypeError::other("invalid Callable return type", ret.span));
                }
                if matches!(ret.kind, TypeAnnotKind::TypeList(_)) {
                    self.errors.push(TypeError::other("invalid Callable return type", ret.span));
                }
                let ret_ty = self.resolve_type_annot(ret)?;
                Ok(Type::Fun {
                    params: param_types,
                    effect: EffectRow::Var(self.fresh.fresh_effect_var()),
                    ret: Box::new(ret_ty),
                })
            }
            TypeAnnotKind::TypeList(items) => {
                let elts: Vec<Type> = items.iter().map(|item| self.resolve_type_annot(item)).collect::<Result<_, _>>()?;
                Ok(Type::Tuple(elts))
            }
            TypeAnnotKind::Unpack(inner) => self.resolve_type_annot(inner),
            TypeAnnotKind::Ellipsis => Ok(Type::Unknown),
            TypeAnnotKind::Unknown => Ok(Type::Unknown),
        }
    }

    pub(super) fn resolve_nat_annot(&mut self, annot: &TypeAnnot) -> Result<NatType, TypeError> {
        match &annot.kind {
            TypeAnnotKind::NatLit(n) => Ok(NatType::Lit(*n)),
            TypeAnnotKind::IntLit(_) | TypeAnnotKind::Invalid => Ok(NatType::Unknown),
            TypeAnnotKind::Named(_name) => Ok(NatType::Var(self.fresh.fresh_nat_var())),
            TypeAnnotKind::NatBinOp { op, left, right } => {
                let l = self.resolve_nat_annot(left)?;
                let r = self.resolve_nat_annot(right)?;
                Ok(match op {
                    NatOp::Add => NatType::Add(Box::new(l), Box::new(r)),
                    NatOp::Mul => NatType::Mul(Box::new(l), Box::new(r)),
                })
            }
            TypeAnnotKind::Unknown => Ok(NatType::Unknown),
            _ => Ok(NatType::Unknown),
        }
    }

    pub(super) fn is_valid_type_alias_expr(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Ident(_) => true,
            ExprKind::None | ExprKind::Ellipsis => true,
            ExprKind::Member { obj, .. } => Self::is_valid_type_alias_expr(obj),
            ExprKind::Index { obj, index } => {
                if !Self::is_valid_type_alias_expr(obj) {
                    return false;
                }
                if matches!(index.kind, ExprKind::Slice { .. })
                    || matches!(&index.kind, ExprKind::Tuple(items) if items.iter().any(|item| matches!(item.kind, ExprKind::Slice { .. })))
                {
                    return false;
                }
                if matches!(&obj.kind, ExprKind::Ident(n)
                    if matches!(n.as_str(), "Annotated" | "Literal" | "Callable"))
                {
                    return true;
                }
                Self::is_valid_type_alias_expr(index)
            }
            ExprKind::BinOp {
                op: BinOp::BitOr,
                left,
                right,
            } => Self::is_valid_type_alias_expr(left) && Self::is_valid_type_alias_expr(right),
            ExprKind::Tuple(elts) => elts.iter().all(|e| Self::is_valid_type_alias_expr(e)),
            ExprKind::Str(_) => true,
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) => false,
            ExprKind::List(_) | ExprKind::Dict(_) | ExprKind::Set(_) => false,
            ExprKind::ListComp { .. } => false,
            ExprKind::Lambda { .. } => false,
            ExprKind::FString(_) => false,
            ExprKind::IfExpr { .. } => false,
            ExprKind::Call { func, .. } => {
                matches!(&func.kind, ExprKind::Ident(n)
                    if matches!(n.as_str(), "TypeVar" | "ParamSpec" | "TypeVarTuple"
                        | "NewType" | "NamedTuple" | "TypedDict"))
            }
            ExprKind::BinOp { .. } => false,
            ExprKind::UnaryOp { .. } => false,
            ExprKind::Starred(inner) => Self::is_valid_type_alias_expr(inner),
            ExprKind::Yield(_) | ExprKind::YieldFrom(_) => false,
            ExprKind::Await(_) => false,
            ExprKind::Slice { .. } => false,
            _ => true,
        }
    }

    pub(super) fn expr_contains_typevar(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => {
                self.type_vars.contains_key(name)
                    || self.module_type_var_names.contains(name)
                    || self.current_class_generic_names().contains(name)
                    || self.current_function_generic_names().contains(name)
            }
            ExprKind::Index { obj, index } => {
                self.expr_contains_typevar(obj) || self.expr_contains_typevar(index)
            }
            ExprKind::Tuple(elts) => elts.iter().any(|e| self.expr_contains_typevar(e)),
            ExprKind::BinOp { left, right, .. } => {
                self.expr_contains_typevar(left) || self.expr_contains_typevar(right)
            }
            ExprKind::Member { obj, .. } => self.expr_contains_typevar(obj),
            ExprKind::Starred(inner) => self.expr_contains_typevar(inner),
            _ => false,
        }
    }
}
