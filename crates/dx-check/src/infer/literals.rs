use super::*;

impl Checker {
    pub(super) fn literal_named_enum_member_type(&self, name: &str) -> Option<Type> {
        let (enum_name, member_name) = name.rsplit_once('.')?;
        let class_info = self.class_infos.get(enum_name)?;
        if !class_info.is_enum {
            return None;
        }
        let member = class_info.fields.get(member_name)?;
        match self.subst.resolve_type(&member.ty) {
            Type::Record { ref name, .. } if name == enum_name => Some(member.ty.clone()),
            Type::ValueObject { ref name, .. } if name == enum_name => Some(member.ty.clone()),
            _ => None,
        }
    }

    fn validate_named_literal_arg(&self, name: &str) -> Result<Option<LiteralValue>, ()> {
        if let Some((enum_name, member_name)) = name.rsplit_once('.')
            && let Some(class_info) = self.class_infos.get(enum_name)
            && class_info.is_enum
        {
            if let Some(member) = class_info.fields.get(member_name) {
                return match self.subst.resolve_type(&member.ty) {
                    Type::Record { name, .. } if name == enum_name => Ok(None),
                    Type::ValueObject { name, .. } if name == enum_name => Ok(None),
                    _ => Err(()),
                };
            }
            if class_info.methods.contains_key(member_name) {
                return Err(());
            }
            return Err(());
        }
        match name {
            "True" => Ok(Some(LiteralValue::Bool(true))),
            "False" => Ok(Some(LiteralValue::Bool(false))),
            "None" => Ok(Some(LiteralValue::None)),
            "int" | "float" | "bool" | "str" | "bytes" | "object" | "Any" | "Never"
            | "NoReturn" | "LiteralString" | "list" | "dict" | "tuple" | "set"
            | "frozenset" | "type" | "Type" => Err(()),
            other if self.type_vars.contains_key(other) => Err(()),
            _ => Ok(None),
        }
    }

    pub(super) fn obvious_literal_type_mismatch(&self, annot_ty: &Type, value: &Expr) -> bool {
        let resolved_annot = self.subst.resolve_type(annot_ty);
        matches!(
            (&resolved_annot, &value.kind),
            (Type::List(_), ExprKind::Dict(_))
                | (Type::Set(_) | Type::FrozenSet(_), ExprKind::Dict(_))
                | (Type::Dict(_, _) | Type::Mapping(_, _), ExprKind::List(_) | ExprKind::Set(_))
                | (
                    Type::Tuple(_) | Type::TupleVar(_) | Type::TupleShape(_),
                    ExprKind::Dict(_) | ExprKind::Set(_)
                )
        )
    }

    pub(super) fn module_literal_type(&self, expr: &Expr) -> Option<Type> {
        match &expr.kind {
            ExprKind::Int(value) => Some(Type::Literal(LiteralValue::Int(*value))),
            ExprKind::Float(_) => Some(Type::Float),
            ExprKind::Bool(value) => Some(Type::Literal(LiteralValue::Bool(*value))),
            ExprKind::Str(value) => Some(Type::Literal(LiteralValue::Str(value.clone()))),
            ExprKind::None => Some(Type::Literal(LiteralValue::None)),
            _ => None,
        }
    }

    /// Validate a type annotation as a Literal argument.
    /// Returns:
    ///   Ok(Some(lit)) — valid literal value
    ///   Ok(None)      — ambiguous (might be valid, e.g. string literal parsed as Named)
    ///   Err(())       — definitely invalid
    pub(super) fn validate_literal_arg(
        &self,
        annot: &TypeAnnot,
    ) -> Result<Option<LiteralValue>, ()> {
        match &annot.kind {
            TypeAnnotKind::NatLit(n) => Ok(Some(LiteralValue::Int(*n as i64))),
            TypeAnnotKind::IntLit(n) => Ok(Some(LiteralValue::Int(*n))),
            TypeAnnotKind::Named(name) => self.validate_named_literal_arg(name),
            TypeAnnotKind::StringExpr(text) => Ok(Some(LiteralValue::Str(text.clone()))),
            TypeAnnotKind::NatBinOp { .. } => Err(()),
            TypeAnnotKind::Subscript { name, .. } if name == "Literal" => Ok(None),
            TypeAnnotKind::Subscript { .. } => Err(()),
            TypeAnnotKind::Union(_) => Err(()),
            TypeAnnotKind::Optional(_) => Err(()),
            TypeAnnotKind::Callable { .. } => Err(()),
            TypeAnnotKind::TypeList(_) => Err(()),
            TypeAnnotKind::Unpack(_) => Err(()),
            TypeAnnotKind::Ellipsis => Err(()),
            TypeAnnotKind::Invalid => Err(()),
            TypeAnnotKind::Unknown => Ok(None),
        }
    }
}

impl Checker {
    pub(super) fn literal_tuple_index(index: &Expr) -> Option<isize> {
        match &index.kind {
            ExprKind::Int(n) => Some(*n as isize),
            ExprKind::UnaryOp { op, operand } if matches!(op, uir::UnaryOp::Neg) => {
                match &operand.kind {
                    ExprKind::Int(n) => Some(-(*n as isize)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(super) fn literal_tuple_index_from_expr_type(&self, index: &Expr, index_ty: &Type) -> Option<isize> {
        Self::literal_tuple_index(index).or_else(|| match self.subst.resolve_type(index_ty) {
            Type::Literal(LiteralValue::Int(n)) => Some(n as isize),
            _ => None,
        })
    }

    pub(super) fn normalize_tuple_index(index: isize, len: usize) -> Option<usize> {
        let len = len as isize;
        let normalized = if index < 0 { len + index } else { index };
        if (0..len).contains(&normalized) {
            Some(normalized as usize)
        } else {
            None
        }
    }
}
