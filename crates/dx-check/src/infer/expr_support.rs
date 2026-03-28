use super::*;

impl Checker {
    fn assert_type_precise_return_typevar(&self, ty: &Type) -> bool {
        match self.subst.resolve_type(ty) {
            Type::Var(id) => self
                .type_var_defs
                .get(&id)
                .is_some_and(|def| def.constraints.is_empty() && def.upper_bound.is_none()),
            _ => false,
        }
    }

    fn assert_type_declared_call_return_supported(&self, ty: &Type) -> bool {
        Self::assert_type_supported(ty)
            || self.type_contains_assert_type_defaulted_var(ty)
            || self.assert_type_precise_return_typevar(ty)
    }

    fn type_contains_assert_type_defaulted_var(&self, ty: &Type) -> bool {
        match self.subst.resolve_type(ty) {
            Type::Var(id) => {
                self.subst.frozen.contains(&id)
                    && self
                        .type_var_defs
                        .get(&id)
                        .and_then(|def| def.default.as_deref())
                        .is_some_and(|default| !matches!(self.subst.resolve_type(default), Type::Unknown | Type::Var(_)))
            }
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TupleVar(inner)
            | Type::TypeType(inner)
            | Type::TypeGuard(inner)
            | Type::TypeIs(inner) => self.type_contains_assert_type_defaulted_var(inner.as_ref()),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                self.type_contains_assert_type_defaulted_var(key.as_ref())
                    || self.type_contains_assert_type_defaulted_var(value.as_ref())
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().any(|item| self.type_contains_assert_type_defaulted_var(item))
            }
            Type::TupleShape(shape) => {
                shape
                    .prefix
                    .iter()
                    .any(|item| self.type_contains_assert_type_defaulted_var(item))
                    || shape
                        .suffix
                        .iter()
                        .any(|item| self.type_contains_assert_type_defaulted_var(item))
                    || match shape.middle.as_ref() {
                        Some(TupleMiddle::Unbounded(inner)) => {
                            self.type_contains_assert_type_defaulted_var(inner.as_ref())
                        }
                        Some(TupleMiddle::TypeVarTuple(id)) => {
                            self.subst.frozen.contains(id)
                                && self
                                    .type_var_defs
                                    .get(id)
                                    .and_then(|def| def.default.as_deref())
                                    .is_some()
                        }
                        None => false,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params.iter().any(|param| self.type_contains_assert_type_defaulted_var(param))
                    || self.type_contains_assert_type_defaulted_var(ret.as_ref())
            }
            Type::Record { fields, .. } => fields
                .iter()
                .any(|(_, field_ty)| self.type_contains_assert_type_defaulted_var(field_ty)),
            Type::ValueObject { base, .. } => {
                self.type_contains_assert_type_defaulted_var(base.as_ref())
            }
            _ => false,
        }
    }

    pub(super) fn types_match(a: &Type, b: &Type) -> bool {
        match (a, b) {
            (Type::Int, Type::Int)
            | (Type::Float, Type::Float)
            | (Type::Complex, Type::Complex)
            | (Type::Bool, Type::Bool)
            | (Type::Str, Type::Str)
            | (Type::Bytes, Type::Bytes)
            | (Type::None, Type::None) => true,
            (Type::Record { name: n1, fields: f1 }, Type::Record { name: n2, fields: f2 }) => {
                n1 == n2 && Self::record_type_args_match(f1, f2)
            }
            (Type::List(a), Type::List(b)) => Self::types_match(a, b),
            (Type::Dict(k1, v1), Type::Dict(k2, v2)) => {
                Self::types_match(k1, k2) && Self::types_match(v1, v2)
            }
            (Type::Tuple(a), Type::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| Self::types_match(x, y))
            }
            _ => false,
        }
    }

    pub(super) fn assert_type_equivalent(a: &Type, b: &Type) -> bool {
        fn enum_member_marker<'a>(fields: &'a [(String, Type)], field_name: &str) -> Option<&'a Type> {
            fields
                .iter()
                .find(|(name, _)| name == field_name)
                .map(|(_, ty)| ty)
        }

        fn enum_member_markers_match(left_fields: &[(String, Type)], right_fields: &[(String, Type)]) -> bool {
            match (
                enum_member_marker(left_fields, "_value_"),
                enum_member_marker(right_fields, "_value_"),
            ) {
                (Some(left), Some(right)) => Checker::assert_type_equivalent(left, right),
                (None, None) => true,
                _ => false,
            }
        }

        fn optional_matches_union(inner: &Type, items: &[Type]) -> bool {
            let mut non_none = Vec::new();
            let mut saw_none = false;
            for item in items {
                if matches!(item, Type::None) {
                    saw_none = true;
                } else {
                    non_none.push(item.clone());
                }
            }
            if !saw_none {
                return false;
            }
            match non_none.len() {
                0 => matches!(inner, Type::None),
                1 => Checker::assert_type_equivalent(inner, &non_none[0]),
                _ => Checker::assert_type_equivalent(inner, &Type::Union(non_none)),
            }
        }

        match (a, b) {
            (Type::Any, Type::Any)
            | (Type::Never, Type::Never)
            | (Type::Unknown, Type::Unknown)
            | (Type::Int, Type::Int)
            | (Type::Float, Type::Float)
            | (Type::Complex, Type::Complex)
            | (Type::Bool, Type::Bool)
            | (Type::Str, Type::Str)
            | (Type::Bytes, Type::Bytes)
            | (Type::None, Type::None)
            | (Type::LiteralString, Type::LiteralString) => true,
            (Type::Literal(x), Type::Literal(y)) => x == y,
            (Type::Record { name: n1, fields: f1 }, Type::Record { name: n2, fields: f2 }) => {
                n1 == n2
                    && Self::record_type_args_match(f1, f2)
                    && enum_member_markers_match(f1, f2)
            }
            (Type::ValueObject { name: n1, .. }, Type::ValueObject { name: n2, .. }) => n1 == n2,
            (Type::List(x), Type::List(y))
            | (Type::Set(x), Type::Set(y))
            | (Type::FrozenSet(x), Type::FrozenSet(y))
            | (Type::Optional(x), Type::Optional(y))
            | (Type::TupleVar(x), Type::TupleVar(y))
            | (Type::TypeType(x), Type::TypeType(y)) => Self::assert_type_equivalent(x, y),
            (Type::Optional(inner), Type::Union(items))
            | (Type::Union(items), Type::Optional(inner)) => optional_matches_union(inner, items),
            (Type::Dict(k1, v1), Type::Dict(k2, v2)) => {
                Self::assert_type_equivalent(k1, k2) && Self::assert_type_equivalent(v1, v2)
            }
            (Type::Tuple(xs), Type::Tuple(ys)) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys.iter()).all(|(x, y)| Self::assert_type_equivalent(x, y))
            }
            (Type::TupleShape(xs), Type::TupleShape(ys)) => {
                xs.prefix.len() == ys.prefix.len()
                    && xs.suffix.len() == ys.suffix.len()
                    && xs
                        .prefix
                        .iter()
                        .zip(ys.prefix.iter())
                        .all(|(x, y)| Self::assert_type_equivalent(x, y))
                    && xs
                        .suffix
                        .iter()
                        .zip(ys.suffix.iter())
                        .all(|(x, y)| Self::assert_type_equivalent(x, y))
                    && match (&xs.middle, &ys.middle) {
                        (None, None) => true,
                        (Some(TupleMiddle::Unbounded(x)), Some(TupleMiddle::Unbounded(y))) => {
                            Self::assert_type_equivalent(x, y)
                        }
                        (Some(TupleMiddle::TypeVarTuple(x)), Some(TupleMiddle::TypeVarTuple(y))) => x == y,
                        _ => false,
                    }
            }
            (Type::Union(xs), Type::Union(ys)) => {
                xs.len() == ys.len()
                    && xs.iter().all(|x| ys.iter().any(|y| Self::assert_type_equivalent(x, y)))
            }
            (Type::Fun { params: p1, ret: r1, .. }, Type::Fun { params: p2, ret: r2, .. }) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2.iter()).all(|(x, y)| Self::assert_type_equivalent(x, y))
                    && Self::assert_type_equivalent(r1, r2)
            }
            _ => false,
        }
    }

    pub(super) fn record_type_args_match(
        left_fields: &[(String, Type)],
        right_fields: &[(String, Type)],
    ) -> bool {
        let left = left_fields.iter().find(|(name, _)| name == "__type_args__").map(|(_, ty)| ty);
        let right = right_fields.iter().find(|(name, _)| name == "__type_args__").map(|(_, ty)| ty);
        match (left, right) {
            (Some(Type::Tuple(xs)), Some(Type::Tuple(ys))) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys.iter()).all(|(x, y)| Self::assert_type_equivalent(x, y))
            }
            (Some(_), Some(_)) => false,
            _ => true,
        }
    }

    pub(super) fn nominal_type_args_conflict(&self, left: &Type, right: &Type) -> bool {
        match (left, right) {
            (
                Type::Record { name: left_name, fields: left_fields },
                Type::Record { name: right_name, fields: right_fields },
            ) if left_name == right_name
                && self.class_infos.get(left_name).is_some_and(|info| {
                    info.type_params.iter().any(|tp| matches!(tp.kind, TypeVarKind::TypeVarTuple))
                }) =>
            {
                let left_type_args = left_fields.iter().find(|(name, _)| name == "__type_args__").map(|(_, ty)| ty);
                let right_type_args = right_fields.iter().find(|(name, _)| name == "__type_args__").map(|(_, ty)| ty);
                match (left_type_args, right_type_args) {
                    (Some(left_ty), Some(right_ty))
                        if Self::assert_type_supported(left_ty)
                            && Self::assert_type_supported(right_ty) =>
                    {
                        !Self::record_type_args_match(left_fields, right_fields)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub(super) fn specialized_record_lineage_types(&self, ty: &Type) -> Vec<Type> {
        fn collect(this: &Checker, ty: &Type, out: &mut Vec<Type>, seen: &mut HashSet<String>) {
            let resolved = this.subst.resolve_type(ty);
            let key = this.subst.display_type(&resolved);
            if !seen.insert(key) {
                return;
            }
            out.push(resolved.clone());
            let Type::Record { name, fields } = &resolved else {
                return;
            };
            let Some(class_info) = this.class_infos.get(name) else {
                return;
            };
            let mut type_arg_map = HashMap::new();
            if let Some(type_args) = this.type_args_from_record_fields(fields) {
                for (tp, arg_ty) in class_info.type_params.iter().zip(type_args.iter()) {
                    type_arg_map.insert(tp.id, arg_ty.clone());
                }
            }
            for base_ty in &class_info.base_types {
                let specialized = this.substitute_type_params(base_ty, &type_arg_map);
                collect(this, &specialized, out, seen);
            }
        }

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        collect(self, ty, &mut out, &mut seen);
        out
    }

    pub(super) fn specialized_base_assignability_conflict(
        &self,
        actual: &Type,
        expected: &Type,
    ) -> bool {
        fn same_family(actual: &Type, expected: &Type) -> bool {
            match (actual, expected) {
                (Type::Dict(..), Type::Dict(..) | Type::Mapping(..))
                | (Type::Mapping(..), Type::Dict(..) | Type::Mapping(..))
                | (Type::List(_), Type::List(_))
                | (Type::Set(_), Type::Set(_))
                | (Type::FrozenSet(_), Type::FrozenSet(_))
                | (Type::Tuple(_), Type::Tuple(_))
                | (Type::Tuple(_), Type::TupleShape(_))
                | (Type::TupleShape(_), Type::Tuple(_))
                | (Type::TupleShape(_), Type::TupleShape(_))
                | (Type::TupleVar(_), Type::TupleVar(_))
                | (Type::TupleVar(_), Type::TupleShape(_))
                | (Type::TupleShape(_), Type::TupleVar(_)) => true,
                (
                    Type::Record { name: left_name, .. },
                    Type::Record { name: right_name, .. },
                ) => left_name == right_name,
                _ => false,
            }
        }

        let resolved_actual = self.subst.resolve_type(actual);
        let resolved_expected = self.subst.resolve_type(expected);
        if !matches!(resolved_actual, Type::Record { .. }) {
            return false;
        }

        let mut saw_related_base = false;
        for candidate in self.specialized_record_lineage_types(&resolved_actual) {
            let resolved_candidate = self.subst.resolve_type(&candidate);
            if !same_family(&resolved_candidate, &resolved_expected) {
                continue;
            }
            if assignable::is_assignable(
                &resolved_candidate,
                &resolved_expected,
                &self.subst,
                &self.hierarchy,
            ) {
                return false;
            }
            saw_related_base = true;
        }
        saw_related_base
    }

    pub(super) fn strict_container_type_mismatch(&self, actual: &Type, expected: &Type) -> bool {
        fn is_concrete_slot(ty: &Type) -> bool {
            match ty {
                Type::Any | Type::Unknown | Type::Never | Type::Var(_) => false,
                Type::List(inner)
                | Type::Set(inner)
                | Type::FrozenSet(inner)
                | Type::Optional(inner)
                | Type::TupleVar(inner)
                | Type::TypeType(inner) => is_concrete_slot(inner.as_ref()),
                Type::Dict(key, value) | Type::Mapping(key, value) => {
                    is_concrete_slot(key.as_ref()) && is_concrete_slot(value.as_ref())
                }
                Type::Tuple(items) | Type::Union(items) => items.iter().all(is_concrete_slot),
                Type::TupleShape(shape) => {
                    shape.prefix.iter().all(is_concrete_slot)
                        && shape.suffix.iter().all(is_concrete_slot)
                        && match &shape.middle {
                            None => true,
                            Some(TupleMiddle::Unbounded(inner)) => is_concrete_slot(inner.as_ref()),
                            Some(TupleMiddle::TypeVarTuple(_)) => false,
                        }
                }
                _ => true,
            }
        }

        fn slot_matches(actual: &Type, expected: &Type) -> bool {
            matches!(expected, Type::Any | Type::Unknown | Type::Var(_))
                || Checker::assert_type_equivalent(actual, expected)
        }

        let resolved_actual = self.subst.resolve_type(actual);
        let resolved_expected = self.subst.resolve_type(expected);
        match &resolved_expected {
            Type::List(expected_inner) => match &resolved_actual {
                Type::List(actual_inner)
                    if is_concrete_slot(actual_inner.as_ref())
                        && is_concrete_slot(expected_inner.as_ref()) =>
                {
                    !slot_matches(actual_inner.as_ref(), expected_inner.as_ref())
                }
                _ => false,
            },
            Type::Dict(expected_key, expected_value) => {
                if !is_concrete_slot(expected_key.as_ref()) || !is_concrete_slot(expected_value.as_ref()) {
                    return false;
                }
                let dict_args_match = |actual_key: &Type, actual_value: &Type| {
                    slot_matches(actual_key, expected_key.as_ref())
                        && slot_matches(actual_value, expected_value.as_ref())
                };
                match &resolved_actual {
                    Type::Dict(actual_key, actual_value)
                        if is_concrete_slot(actual_key.as_ref())
                            && is_concrete_slot(actual_value.as_ref()) =>
                    {
                        !dict_args_match(actual_key.as_ref(), actual_value.as_ref())
                    }
                    Type::Record { .. } => {
                        for candidate in self.specialized_record_lineage_types(&resolved_actual) {
                            if let Type::Dict(actual_key, actual_value) =
                                self.subst.resolve_type(&candidate)
                            {
                                if !is_concrete_slot(actual_key.as_ref())
                                    || !is_concrete_slot(actual_value.as_ref())
                                {
                                    continue;
                                }
                                if dict_args_match(actual_key.as_ref(), actual_value.as_ref()) {
                                    return false;
                                }
                                return true;
                            }
                        }
                        false
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub(super) fn assert_type_nested_supported(ty: &Type) -> bool {
        match ty {
            Type::Unknown | Type::Var(_) => false,
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::Optional(inner)
            | Type::TypeType(inner) => Self::assert_type_nested_supported(inner),
            Type::Dict(key, value) => {
                Self::assert_type_nested_supported(key) && Self::assert_type_nested_supported(value)
            }
            Type::Tuple(items) => items.iter().all(Self::assert_type_nested_supported),
            Type::Union(items) => items.iter().all(Self::assert_type_nested_supported),
            Type::TupleVar(_) => false,
            Type::TupleShape(shape) => {
                shape.prefix.iter().all(Self::assert_type_nested_supported)
                    && shape.suffix.iter().all(Self::assert_type_nested_supported)
                    && match &shape.middle {
                        None => true,
                        Some(TupleMiddle::Unbounded(inner)) => Self::assert_type_nested_supported(inner),
                        Some(TupleMiddle::TypeVarTuple(_)) => false,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params.iter().all(Self::assert_type_nested_supported)
                    && Self::assert_type_nested_supported(ret)
            }
            Type::Record { fields, .. } => {
                fields.iter().all(|(_, field_ty)| Self::assert_type_nested_supported(field_ty))
            }
            Type::ValueObject { base, .. } => Self::assert_type_nested_supported(base),
            _ => true,
        }
    }

    pub(super) fn assert_type_supported(ty: &Type) -> bool {
        match ty {
            Type::Union(items) => {
                !items.is_empty()
                    && items.iter().all(Self::assert_type_nested_supported)
                    && items.iter().any(|item| matches!(item, Type::Tuple(_) | Type::TupleShape(_)))
            }
            other => Self::assert_type_nested_supported(other),
        }
    }

    fn assert_type_safe_direct_param_union_item(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Int
                | Type::Float
                | Type::Complex
                | Type::Bool
                | Type::Str
                | Type::Bytes
                | Type::None
                | Type::Literal(_)
                | Type::LiteralString
        )
    }

    fn assert_type_direct_param_union_supported(&self, expr: &Expr, ty: &Type) -> bool {
        let ExprKind::Ident(name) = &expr.kind else {
            return false;
        };
        let Type::Union(items) = ty else {
            return false;
        };
        if items.is_empty() || !items.iter().all(Self::assert_type_safe_direct_param_union_item) {
            return false;
        }
        let Some(binding) = self.env.lookup(name) else {
            return false;
        };
        binding.annotated
            && binding.param_kind.is_some()
            && !self.assert_type_name_is_flow_sensitive(name)
    }

    pub(super) fn assert_type_expected_supported(ty: &Type) -> bool {
        match ty {
            Type::Union(items) => !items.is_empty() && items.iter().all(Self::assert_type_nested_supported),
            other => Self::assert_type_nested_supported(other),
        }
    }

    pub(super) fn assert_type_value_expr_supported(&self, expr: &Expr, value_ty: &Type) -> bool {
        let resolved = self.subst.resolve_type(value_ty);
        if !Self::assert_type_supported(&resolved) && !self.assert_type_direct_param_union_supported(expr, &resolved) {
            return false;
        }
        match &expr.kind {
            ExprKind::Call { func, .. } => match &func.kind {
                ExprKind::Ident(name) => {
                    if self.class_infos.get(name).is_some_and(|info| info.is_enum) {
                        return true;
                    }
                    if self.overloads.contains_key(name) || self.is_class_symbol_name(name) {
                        return false;
                    }
                    let Some(binding) = self.env.lookup(name) else {
                        return false;
                    };
                    match self.subst.resolve_type(&binding.ty) {
                        Type::Fun { ret, .. } => {
                            self.assert_type_declared_call_return_supported(ret.as_ref())
                        }
                        _ => false,
                    }
                }
                ExprKind::Member { .. } => true,
                _ => false,
            },
            ExprKind::Index { obj, index } => {
                matches!(&obj.kind, ExprKind::Ident(name) if self.class_infos.get(name).is_some_and(|info| info.is_enum))
                    && matches!(&index.kind, ExprKind::Str(_))
            }
            ExprKind::Member { obj, field } => self.assert_type_enum_member_expr_supported(obj, field),
            ExprKind::Ident(n) if n.len() <= 2 && n.chars().next().map_or(false, |c| c.is_uppercase()) => false,
            ExprKind::Ident(n) => self.env.lookup(n).is_some_and(|binding| binding.annotated),
            _ => true,
        }
    }

    pub(super) fn assert_type_enum_member_expr_supported(&self, obj: &Expr, field: &str) -> bool {
        let enum_member_field = matches!(field, "value" | "_value_" | "name" | "_name_");
        match &obj.kind {
            ExprKind::Ident(name) => {
                if self.class_infos.get(name).is_some_and(|info| info.is_enum) {
                    return true;
                }
                if enum_member_field
                    && self.env.lookup(name).is_some_and(|binding| self.type_is_enum_like(&binding.ty))
                {
                    return true;
                }
                false
            }
            ExprKind::Member { obj: inner_obj, field: inner_field } => {
                if self.class_infos.get(inner_field).is_some_and(|info| info.is_enum) {
                    return true;
                }
                if let ExprKind::Ident(enum_name) = &inner_obj.kind {
                    self.class_infos.get(enum_name).is_some_and(|info| info.is_enum)
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    pub(super) fn type_is_enum_like(&self, ty: &Type) -> bool {
        match self.subst.resolve_type(ty) {
            Type::Record { name, .. } => self.class_infos.get(&name).is_some_and(|info| info.is_enum),
            Type::Union(items) => !items.is_empty() && items.iter().all(|item| self.type_is_enum_like(item)),
            _ => false,
        }
    }

    pub(super) fn protocol_has_data_members(&self, proto_name: &str) -> bool {
        self.class_infos
            .get(proto_name)
            .is_some_and(|info| !info.fields.is_empty())
    }

    pub(super) fn class_name_for_runtime_check_target(
        &self,
        expr: &Expr,
        ty: &Type,
        is_issubclass: bool,
    ) -> Option<String> {
        if is_issubclass
            && let ExprKind::Ident(name) = &expr.kind
            && self.is_class_symbol_name(name)
        {
            return Some(name.clone());
        }
        match self.subst.resolve_type(ty) {
            Type::Record { name, .. } if !is_issubclass => Some(name),
            Type::TypeType(inner) => match inner.as_ref() {
                Type::Record { name, .. } => Some(name.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn protocol_runtime_check_unsafe_overlap(
        &self,
        first_arg_expr: &Expr,
        first_arg_ty: &Type,
        proto_name: &str,
        is_issubclass: bool,
    ) -> bool {
        let Some(class_name) =
            self.class_name_for_runtime_check_target(first_arg_expr, first_arg_ty, is_issubclass)
        else {
            return false;
        };
        let proto_ty = Type::Record { name: proto_name.to_string(), fields: vec![] };
        if self.instance_class_satisfies_protocol(first_arg_ty, &class_name, &proto_ty) {
            return false;
        }
        let Some(class_info) = self.class_infos.get(&class_name) else {
            return false;
        };
        let Some(proto_info) = self.class_infos.get(proto_name) else {
            return false;
        };
        proto_info.fields.keys().any(|name| {
            class_info.fields.contains_key(name) || class_info.methods.contains_key(name)
        }) || proto_info.methods.keys().any(|name| {
            class_info.fields.contains_key(name) || class_info.methods.contains_key(name)
        })
    }

    pub(super) fn validate_runtime_protocol_check_arg(
        &mut self,
        first_arg_expr: &Expr,
        arg_expr: &Expr,
        first_arg_ty: &Type,
        is_issubclass: bool,
        span: Span,
    ) {
        match &arg_expr.kind {
            ExprKind::Tuple(items) => {
                for item in items {
                    self.validate_runtime_protocol_check_arg(
                        first_arg_expr,
                        item,
                        first_arg_ty,
                        is_issubclass,
                        item.span,
                    );
                }
            }
            _ => {
                let Some(arg_ty) = self.expr_as_type(arg_expr) else {
                    return;
                };
                let Type::Record { name, .. } = self.subst.resolve_type(&arg_ty) else {
                    return;
                };
                let Some(info) = self.class_infos.get(&name) else {
                    return;
                };
                if info.is_typeddict {
                    self.errors.push(TypeError::other(
                        format!("TypedDict '{}' cannot be used with runtime class checks", name),
                        span,
                    ));
                    return;
                }
                if !info.is_protocol {
                    return;
                }
                if !info.is_runtime_checkable {
                    self.errors.push(TypeError::other(
                        format!("protocol '{}' is not runtime_checkable", name),
                        span,
                    ));
                    return;
                }
                if is_issubclass && self.protocol_has_data_members(&name) {
                    self.errors.push(TypeError::other(
                        format!("issubclass cannot be used with data protocol '{}'", name),
                        span,
                    ));
                    return;
                }
                if self.protocol_runtime_check_unsafe_overlap(first_arg_expr, first_arg_ty, &name, is_issubclass) {
                    self.errors.push(TypeError::other(
                        format!("unsafe overlap with runtime-checkable protocol '{}'", name),
                        span,
                    ));
                }
            }
        }
    }

    pub(super) fn runtime_namedtuple_field_name(&self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::Str(name) => Some(name.clone()),
            ExprKind::Ident(name) => self.final_string_literals.get(name).cloned(),
            _ => None,
        }
    }

    pub(super) fn synthesize_namedtuple_classinfo_from_assignment(
        &self,
        name: &str,
        value: &Expr,
    ) -> Option<ClassInfo> {
        let ExprKind::Call { func, args, kwargs } = &value.kind else {
            return None;
        };
        let mut fields = HashMap::new();
        let mut field_order = Vec::new();
        let type_vars: HashMap<String, TypeVarDef> = self
            .type_var_defs
            .values()
            .map(|def| (def.name.clone(), def.clone()))
            .collect();
        match &func.kind {
            ExprKind::Ident(callee) if callee == "NamedTuple" => {
                let fields_expr = args.get(1)?;
                let items = match &fields_expr.kind {
                    ExprKind::List(items) | ExprKind::Tuple(items) => items,
                    _ => return None,
                };
                for item in items {
                    let ExprKind::Tuple(parts) = &item.kind else {
                        return None;
                    };
                    if parts.len() != 2 {
                        return None;
                    }
                    let field_name = self.runtime_namedtuple_field_name(&parts[0])?;
                    let field_ty = crate::declare::resolve_type_expr(&parts[1], &type_vars)?;
                    field_order.push(field_name.clone());
                    fields.insert(
                        field_name.clone(),
                        MemberInfo {
                            ty: field_ty,
                            assignment_ty: None,
                            declared_type_name: None,
                            contains_self_type: false,
                            contains_self_return_type: false,
                            is_deprecated: false,
                            setter_is_deprecated: false,
                            is_classvar: false,
                            is_required: true,
                            is_readonly: false,
                            is_kw_only: false,
                            is_initvar: false,
                            is_final: false,
                            is_property: false,
                            has_setter: false,
                            is_static: false,
                            is_classmethod: false,
                            is_abstract: false,
                            has_default: false,
                            include_in_init: true,
                            init_alias: None,
                            defined_in: name.to_string(),
                        },
                    );
                }
            }
            ExprKind::Ident(callee) if callee == "namedtuple" => {
                let fields_expr = args.get(1)?;
                let rename = kwargs
                    .iter()
                    .find(|(kw_name, _)| kw_name == "rename")
                    .is_some_and(|(_, expr)| matches!(expr.kind, ExprKind::Bool(true)));
                if rename {
                    return None;
                }
                let field_names = self.parse_namedtuple_field_names(fields_expr)?;
                let defaults = kwargs
                    .iter()
                    .find(|(kw_name, _)| kw_name == "defaults")
                    .and_then(|(_, expr)| match &expr.kind {
                        ExprKind::List(items) | ExprKind::Tuple(items) => Some(items.len()),
                        _ => None,
                    })
                    .unwrap_or(0);
                let total = field_names.len();
                for (idx, field_name) in field_names.into_iter().enumerate() {
                    field_order.push(field_name.clone());
                    fields.insert(
                        field_name.clone(),
                        MemberInfo {
                            ty: Type::Unknown,
                            assignment_ty: None,
                            declared_type_name: None,
                            contains_self_type: false,
                            contains_self_return_type: false,
                            is_deprecated: false,
                            setter_is_deprecated: false,
                            is_classvar: false,
                            is_required: true,
                            is_readonly: false,
                            is_kw_only: false,
                            is_initvar: false,
                            is_final: false,
                            is_property: false,
                            has_setter: false,
                            is_static: false,
                            is_classmethod: false,
                            is_abstract: false,
                            has_default: idx + defaults >= total,
                            include_in_init: true,
                            init_alias: None,
                            defined_in: name.to_string(),
                        },
                    );
                }
            }
            _ => return None,
        }
        Some(ClassInfo {
            name: name.to_string(),
            type_params: vec![],
            bases: vec!["NamedTuple".to_string()],
            base_types: vec![],
            metaclass_name: None,
            fields,
            field_order,
            methods: HashMap::new(),
            mro: vec![name.to_string()],
            is_protocol: false,
            is_runtime_checkable: false,
            is_abstract: false,
            is_final: false,
            is_typeddict: false,
            typeddict_total: true,
            typeddict_closed: None,
            typeddict_extra_items: None,
            typeddict_extra_items_readonly: false,
            is_enum: false,
            is_dataclass: false,
            dataclass_init: true,
            dataclass_match_args: false,
            dataclass_has_explicit_match_args: false,
            dataclass_eq: false,
            dataclass_order: false,
            dataclass_unsafe_hash: false,
            dataclass_frozen: false,
            dataclass_slots: false,
            dataclass_transform_generated: false,
            slots: None,
            dataclass_simple_ctor: false,
            has_explicit_init: false,
            explicit_init_self_type: None,
            explicit_init_param_names: vec![],
            explicit_init_params: vec![],
            explicit_init_param_kinds: vec![],
            explicit_init_param_has_default: vec![],
            explicit_init_min_arity: 0,
            explicit_init_has_varargs: false,
            explicit_init_has_varkwargs: false,
            has_explicit_new: false,
            explicit_new_cls_type: None,
            explicit_new_param_names: vec![],
            explicit_new_params: vec![],
            explicit_new_param_kinds: vec![],
            explicit_new_param_has_default: vec![],
            explicit_new_min_arity: 0,
            explicit_new_has_varargs: false,
            explicit_new_has_varkwargs: false,
            explicit_new_return: None,
            explicit_new_returns_instance: false,
            has_explicit_call: false,
            explicit_call_cls_type: None,
            explicit_call_param_names: vec![],
            explicit_call_params: vec![],
            explicit_call_param_kinds: vec![],
            explicit_call_param_has_default: vec![],
            explicit_call_min_arity: 0,
            explicit_call_has_varargs: false,
            explicit_call_has_varkwargs: false,
            explicit_call_return: None,
            explicit_call_returns_instance: false,
            is_namedtuple: true,
        })
    }

    pub(super) fn is_valid_namedtuple_field_name(name: &str) -> bool {
        if name.starts_with('_') || name.is_empty() {
            return false;
        }
        let mut chars = name.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !(first == '_' || first.is_ascii_alphabetic()) {
            return false;
        }
        if !chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric()) {
            return false;
        }
        !matches!(
            name,
            "False" | "None" | "True" | "and" | "as" | "assert" | "async" | "await" | "break"
                | "class" | "continue" | "def" | "del" | "elif" | "else" | "except"
                | "finally" | "for" | "from" | "global" | "if" | "import" | "in" | "is"
                | "lambda" | "nonlocal" | "not" | "or" | "pass" | "raise" | "return"
                | "try" | "while" | "with" | "yield" | "match" | "case"
        )
    }

    pub(super) fn check_namedtuple_tuple_assignment(
        &mut self,
        value_ty: &Type,
        annot_ty: &Type,
        span: Span,
    ) -> bool {
        let Some(items) = self.namedtuple_items(value_ty) else {
            return false;
        };
        let resolved_annot = self.subst.resolve_type(annot_ty);
        match resolved_annot {
            Type::Tuple(expected) => {
                if expected.len() == 2 && matches!(expected[1], Type::Unknown) {
                    for actual in &items {
                        if !assignable::is_assignable(
                            actual,
                            &expected[0],
                            &self.subst,
                            &self.hierarchy,
                        ) {
                            self.errors.push(TypeError::mismatch(
                                self.subst.display_type(&expected[0]),
                                self.subst.display_type(actual),
                                span,
                            ));
                            return true;
                        }
                    }
                    return true;
                }
                if items.len() != expected.len() {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&Type::Tuple(expected)),
                        self.subst.display_type(&Type::Tuple(items)),
                        span,
                    ));
                    return true;
                }
                for (actual, expected_ty) in items.iter().zip(expected.iter()) {
                    if !assignable::is_assignable(actual, expected_ty, &self.subst, &self.hierarchy)
                    {
                        self.errors.push(TypeError::mismatch(
                            self.subst.display_type(expected_ty),
                            self.subst.display_type(actual),
                            span,
                        ));
                        return true;
                    }
                }
                true
            }
            Type::TupleVar(inner) => {
                if items.iter().any(|item| {
                    !assignable::is_assignable(item, inner.as_ref(), &self.subst, &self.hierarchy)
                }) {
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(inner.as_ref()),
                        self.subst.display_type(&Type::Tuple(items)),
                        span,
                    ));
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn type_form_assignable(&self, actual: &Type, expected: &Type) -> bool {
        fn normalize_type_form_type(ty: Type) -> Type {
            match ty {
                Type::Literal(LiteralValue::None) => Type::None,
                Type::Union(items) => {
                    let normalized: Vec<Type> =
                        items.into_iter().map(normalize_type_form_type).collect();
                    let mut has_none = false;
                    let mut others = Vec::new();
                    for item in normalized {
                        if matches!(item, Type::None) {
                            has_none = true;
                        } else {
                            others.push(item);
                        }
                    }
                    if has_none {
                        match others.len() {
                            0 => Type::None,
                            1 => Type::Optional(Box::new(others.into_iter().next().unwrap())),
                            _ => Type::Optional(Box::new(Type::Union(others))),
                        }
                    } else {
                        Type::Union(others)
                    }
                }
                Type::Optional(inner) => Type::Optional(Box::new(normalize_type_form_type(*inner))),
                other => other,
            }
        }

        fn is_structured_type_form(ty: &Type) -> bool {
            matches!(
                ty,
                Type::List(_)
                    | Type::Set(_)
                    | Type::FrozenSet(_)
                    | Type::Dict(_, _)
                    | Type::Mapping(_, _)
                    | Type::Tuple(_)
                    | Type::TupleVar(_)
                    | Type::TupleShape { .. }
                    | Type::Optional(_)
                    | Type::Union(_)
                    | Type::TypeType(_)
            )
        }

        let actual = normalize_type_form_type(self.subst.resolve_type(actual));
        let expected = normalize_type_form_type(self.subst.resolve_type(expected));
        if matches!(actual, Type::Any) || matches!(expected, Type::Any) {
            return true;
        }
        if Self::assert_type_equivalent(&actual, &expected) {
            return true;
        }
        match (&actual, &expected) {
            (Type::None, Type::Optional(_)) => true,
            (Type::Optional(actual_inner), Type::Optional(expected_inner)) => {
                self.type_form_assignable(actual_inner.as_ref(), expected_inner.as_ref())
            }
            (inner, Type::Optional(expected_inner)) => {
                self.type_form_assignable(inner, expected_inner.as_ref())
            }
            (Type::Union(actual_items), Type::Union(expected_items)) => actual_items.iter().all(
                |actual_item| {
                    expected_items
                        .iter()
                        .any(|expected_item| self.type_form_assignable(actual_item, expected_item))
                },
            ),
            (actual_ty, Type::Union(expected_items)) => expected_items
                .iter()
                .any(|expected_item| self.type_form_assignable(actual_ty, expected_item)),
            (Type::List(actual_inner), Type::List(expected_inner))
            | (Type::Set(actual_inner), Type::Set(expected_inner))
            | (Type::FrozenSet(actual_inner), Type::FrozenSet(expected_inner))
            | (Type::TupleVar(actual_inner), Type::TupleVar(expected_inner))
            | (Type::TypeType(actual_inner), Type::TypeType(expected_inner)) => {
                self.type_form_assignable(actual_inner.as_ref(), expected_inner.as_ref())
            }
            (Type::Dict(actual_k, actual_v), Type::Dict(expected_k, expected_v))
            | (Type::Mapping(actual_k, actual_v), Type::Mapping(expected_k, expected_v)) => {
                self.type_form_assignable(actual_k.as_ref(), expected_k.as_ref())
                    && self.type_form_assignable(actual_v.as_ref(), expected_v.as_ref())
            }
            (Type::Tuple(actual_items), Type::Tuple(expected_items))
                if actual_items.len() == expected_items.len() =>
            {
                actual_items
                    .iter()
                    .zip(expected_items.iter())
                    .all(|(actual_item, expected_item)| {
                        self.type_form_assignable(actual_item, expected_item)
                    })
            }
            _ if is_structured_type_form(&actual) || is_structured_type_form(&expected) => false,
            _ => assignable::is_assignable(&actual, &expected, &self.subst, &self.hierarchy),
        }
    }
}
