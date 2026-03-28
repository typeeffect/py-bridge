use super::*;

impl Checker {
    /// Validate a dict literal against a TypedDict's field definitions.
    /// Reports errors for: missing required keys, extra keys, wrong value types.
    pub(super) fn check_typeddict_literal(
        &mut self,
        dict_pairs: &[(Expr, Expr)],
        td_name: &str,
        span: Span,
    ) {
        let Some(td_fields) = self.collect_typeddict_fields(td_name) else {
            return;
        };
        let extra_items_ty = self.collect_typeddict_extra_items(td_name);

        let mut seen_keys = HashSet::new();
        let mut saw_non_literal_key = false;

        for (key, value) in dict_pairs {
            let ExprKind::Str(key_name) = &key.kind else {
                saw_non_literal_key = true;
                self.errors.push(TypeError::other(
                    "TypedDict keys must be string literals",
                    key.span,
                ));
                continue;
            };
            seen_keys.insert(key_name.clone());

            if let Some(field) = td_fields.get(key_name) {
                let field_ty = self.subst.resolve_type(&field.ty);
                let nested_td_name = match &field_ty {
                    Type::Record { name, .. }
                        if self.class_infos.get(name).is_some_and(|info| info.is_typeddict) =>
                    {
                        Some(name.as_str())
                    }
                    _ => field
                        .declared_type_name
                        .as_deref()
                        .filter(|name| self.class_infos.get(*name).is_some_and(|info| info.is_typeddict)),
                };
                if let (Some(nested_td_name), ExprKind::Dict(items)) = (nested_td_name, &value.kind) {
                    self.check_typeddict_literal(items, nested_td_name, value.span);
                }
                let val_ty = self.infer_expr(value).unwrap_or(Type::Unknown);
                if !assignable::is_assignable(&val_ty, &field.ty, &self.subst, &self.hierarchy) {
                    let vt = self.subst.resolve_type(&val_ty);
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(&field.ty),
                        self.subst.display_type(&vt),
                        value.span,
                    ));
                }
            } else if let Some(extra_ty) = &extra_items_ty {
                let resolved_extra = self.subst.resolve_type(extra_ty);
                if let (Type::Record { name, .. }, ExprKind::Dict(items)) = (&resolved_extra, &value.kind)
                    && self.class_infos.get(name).is_some_and(|info| info.is_typeddict)
                {
                    self.check_typeddict_literal(items, name, value.span);
                }
                let val_ty = self.infer_expr(value).unwrap_or(Type::Unknown);
                if !assignable::is_assignable(&val_ty, extra_ty, &self.subst, &self.hierarchy) {
                    let vt = self.subst.resolve_type(&val_ty);
                    self.errors.push(TypeError::mismatch(
                        self.subst.display_type(extra_ty),
                        self.subst.display_type(&vt),
                        value.span,
                    ));
                }
            } else {
                self.errors.push(TypeError::other(
                    format!("extra key '{}' for TypedDict '{}'", key_name, td_name),
                    key.span,
                ));
            }
        }

        for (field_name, field) in &td_fields {
            if !saw_non_literal_key && field.is_required && !seen_keys.contains(field_name) {
                self.errors.push(TypeError::other(
                    format!("missing required key '{}' for TypedDict '{}'", field_name, td_name),
                    span,
                ));
            }
        }
    }

    pub(super) fn collect_typeddict_fields(
        &self,
        td_name: &str,
    ) -> Option<HashMap<String, MemberInfo>> {
        if !self.class_infos.get(td_name).is_some_and(|info| info.is_typeddict) {
            return None;
        }
        let mut out = HashMap::new();
        self.collect_typeddict_fields_into(td_name, &mut out);
        Some(out)
    }

    pub(super) fn collect_typeddict_fields_into(
        &self,
        td_name: &str,
        out: &mut HashMap<String, MemberInfo>,
    ) {
        let Some(info) = self.class_infos.get(td_name) else {
            return;
        };
        for base in &info.bases {
            if self.class_infos.get(base).is_some_and(|base_info| base_info.is_typeddict) {
                self.collect_typeddict_fields_into(base, out);
            }
        }
        for field_name in &info.field_order {
            if let Some(field) = info.fields.get(field_name) {
                out.insert(field_name.clone(), field.clone());
            }
        }
    }

    pub(super) fn collect_typeddict_extra_items(&self, td_name: &str) -> Option<Type> {
        let info = self.class_infos.get(td_name)?;
        if let Some(extra) = &info.typeddict_extra_items {
            return Some(extra.clone());
        }
        for base in &info.bases {
            if self.class_infos.get(base).is_some_and(|base_info| base_info.is_typeddict) {
                if let Some(extra) = self.collect_typeddict_extra_items(base) {
                    return Some(extra);
                }
            }
        }
        None
    }

    pub(super) fn collect_typeddict_effective_extra_items(
        &self,
        td_name: &str,
    ) -> Option<(Type, bool, bool)> {
        let info = self.class_infos.get(td_name)?;
        if let Some(extra) = &info.typeddict_extra_items {
            return Some((extra.clone(), info.typeddict_extra_items_readonly, true));
        }
        for base in &info.bases {
            if self.class_infos.get(base).is_some_and(|base_info| base_info.is_typeddict) {
                if let Some(extra) = self.collect_typeddict_effective_extra_items(base) {
                    return Some(extra);
                }
            }
        }
        if info.typeddict_closed == Some(true) {
            return Some((Type::Never, true, false));
        }
        Some((Type::Any, true, false))
    }

    pub(super) fn collect_typeddict_effective_closed(&self, td_name: &str) -> Option<bool> {
        let info = self.class_infos.get(td_name)?;
        if let Some(closed) = info.typeddict_closed {
            return Some(closed);
        }
        for base in &info.bases {
            if self.class_infos.get(base).is_some_and(|base_info| base_info.is_typeddict) {
                if let Some(closed) = self.collect_typeddict_effective_closed(base) {
                    return Some(closed);
                }
            }
        }
        Some(false)
    }

    pub(super) fn typeddict_types_compatible(&self, src_name: &str, dst_name: &str) -> bool {
        let Some(src_fields) = self.collect_typeddict_fields(src_name) else {
            return false;
        };
        let Some(dst_fields) = self.collect_typeddict_fields(dst_name) else {
            return false;
        };
        for (field_name, dst_field) in &dst_fields {
            let Some(src_field) = src_fields.get(field_name) else {
                if dst_field.is_readonly
                    && !dst_field.is_required
                    && self.typeddict_is_top_type(&dst_field.ty)
                {
                    continue;
                }
                return false;
            };
            if !self.typeddict_item_compatible(src_field, dst_field) {
                return false;
            }
        }
        let Some(dst_extra) = self.collect_typeddict_effective_extra_items(dst_name) else {
            return false;
        };
        for (field_name, src_field) in &src_fields {
            if dst_fields.contains_key(field_name) {
                continue;
            }
            if !self.typeddict_field_compatible_with_extra(src_field, &dst_extra) {
                return false;
            }
        }
        let Some(src_extra) = self.collect_typeddict_effective_extra_items(src_name) else {
            return false;
        };
        if !self.typeddict_extra_items_compatible(&src_extra, &dst_extra) {
            return false;
        }
        true
    }

    pub(super) fn typeddict_uses_advanced_features(&self, td_name: &str) -> bool {
        let Some(info) = self.class_infos.get(td_name) else {
            return false;
        };
        for base in &info.bases {
            if self.class_infos.get(base).is_some_and(|base_info| base_info.is_typeddict)
                && self.typeddict_uses_advanced_features(base)
            {
                return true;
            }
        }
        false
    }

    pub(super) fn typeddict_assignable_to_dict(
        &self,
        src_name: &str,
        key_ty: &Type,
        value_ty: &Type,
    ) -> bool {
        if !assignable::is_assignable(&Type::Str, key_ty, &self.subst, &self.hierarchy) {
            return false;
        }
        let Some(dict_value_ty) = self.typeddict_mutable_dict_value_type(src_name) else {
            return false;
        };
        assignable::is_assignable(&dict_value_ty, value_ty, &self.subst, &self.hierarchy)
            && assignable::is_assignable(value_ty, &dict_value_ty, &self.subst, &self.hierarchy)
    }

    pub(super) fn typeddict_assignable_to_mapping(
        &self,
        src_name: &str,
        key_ty: &Type,
        value_ty: &Type,
    ) -> bool {
        if !assignable::is_assignable(&Type::Str, key_ty, &self.subst, &self.hierarchy) {
            return false;
        }
        let Some(fields) = self.collect_typeddict_fields(src_name) else {
            return false;
        };
        match self.collect_typeddict_extra_items(src_name) {
            Some(extra_ty) => {
                if fields.values().any(|field| {
                    !assignable::is_assignable(&field.ty, value_ty, &self.subst, &self.hierarchy)
                }) {
                    return false;
                }
                assignable::is_assignable(&extra_ty, value_ty, &self.subst, &self.hierarchy)
            }
            None => {
                let resolved_value = self.subst.resolve_type(value_ty);
                matches!(resolved_value, Type::Any | Type::Unknown)
                    || matches!(resolved_value, Type::Record { name, .. } if name == "object")
            }
        }
    }

    pub(super) fn typeddict_value_union_type(&self, td_name: &str) -> Option<Type> {
        let fields = self.collect_typeddict_fields(td_name)?;
        let mut tys: Vec<Type> = fields.values().map(|field| field.ty.clone()).collect();
        if let Some(extra_ty) = self.collect_typeddict_extra_items(td_name) {
            tys.push(extra_ty);
        }
        let mut out: Vec<Type> = Vec::new();
        for ty in tys {
            if !out.iter().any(|existing| Self::types_match(existing, &ty)) {
                out.push(ty);
            }
        }
        match out.len() {
            0 => Some(Type::Never),
            1 => out.into_iter().next(),
            _ => Some(Type::Union(out)),
        }
    }

    pub(super) fn typeddict_mutable_dict_value_type(&self, td_name: &str) -> Option<Type> {
        let fields = self.collect_typeddict_fields(td_name)?;
        let (extra_ty, extra_readonly, explicit_extra) =
            self.collect_typeddict_effective_extra_items(td_name)?;
        if !explicit_extra || extra_readonly {
            return None;
        }
        for field in fields.values() {
            if field.is_readonly || field.is_required {
                return None;
            }
            if !assignable::is_assignable(&field.ty, &extra_ty, &self.subst, &self.hierarchy)
                || !assignable::is_assignable(&extra_ty, &field.ty, &self.subst, &self.hierarchy)
            {
                return None;
            }
        }
        Some(extra_ty)
    }

    pub(super) fn typeddict_item_compatible(
        &self,
        src_field: &MemberInfo,
        dst_field: &MemberInfo,
    ) -> bool {
        if !dst_field.is_readonly && src_field.is_readonly {
            return false;
        }
        let values_ok = if dst_field.is_readonly {
            Self::typeddict_covariant_assignable(
                &src_field.ty,
                &dst_field.ty,
                &self.subst,
                &self.hierarchy,
            )
        } else {
            Self::typeddict_type_equivalent(&src_field.ty, &dst_field.ty)
        };
        if !values_ok {
            return false;
        }
        if dst_field.is_required && !src_field.is_required {
            return false;
        }
        if !dst_field.is_required && !dst_field.is_readonly && src_field.is_required {
            return false;
        }
        true
    }

    pub(super) fn typeddict_inherited_item_compatible(
        &self,
        child_field: &MemberInfo,
        base_field: &MemberInfo,
    ) -> bool {
        if !base_field.is_readonly && child_field.is_readonly {
            return false;
        }
        let values_ok = if base_field.is_readonly {
            let child_ty = self.subst.resolve_type(&child_field.ty);
            let base_ty = self.subst.resolve_type(&base_field.ty);
            match (&child_ty, &base_ty) {
                (Type::List(a), Type::List(b))
                | (Type::Set(a), Type::Set(b)) => Self::typeddict_type_equivalent(a, b),
                (Type::Dict(ka, va), Type::Dict(kb, vb)) => {
                    Self::typeddict_type_equivalent(ka, kb)
                        && Self::typeddict_type_equivalent(va, vb)
                }
                _ => assignable::is_assignable(
                    &child_ty,
                    &base_ty,
                    &self.subst,
                    &self.hierarchy,
                ),
            }
        } else {
            Self::typeddict_type_equivalent(&child_field.ty, &base_field.ty)
        };
        if !values_ok {
            return false;
        }
        if base_field.is_required && !child_field.is_required {
            return false;
        }
        if !base_field.is_required && !base_field.is_readonly && child_field.is_required {
            return false;
        }
        true
    }

    pub(super) fn typeddict_field_compatible_with_extra(
        &self,
        src_field: &MemberInfo,
        dst_extra: &(Type, bool, bool),
    ) -> bool {
        let (dst_extra_ty, dst_extra_readonly, _dst_extra_explicit) = dst_extra;
        if !dst_extra_readonly && src_field.is_readonly {
            return false;
        }
        if !dst_extra_readonly && src_field.is_required {
            return false;
        }
        if *dst_extra_readonly {
            Self::typeddict_covariant_assignable(
                &src_field.ty,
                dst_extra_ty,
                &self.subst,
                &self.hierarchy,
            )
        } else {
            Self::typeddict_type_equivalent(&src_field.ty, dst_extra_ty)
        }
    }

    pub(super) fn typeddict_extra_items_compatible(
        &self,
        src_extra: &(Type, bool, bool),
        dst_extra: &(Type, bool, bool),
    ) -> bool {
        let (src_ty, src_readonly, _src_explicit) = src_extra;
        let (dst_ty, dst_readonly, _dst_explicit) = dst_extra;
        if !dst_readonly && *src_readonly {
            return false;
        }
        if *dst_readonly {
            Self::typeddict_covariant_assignable(src_ty, dst_ty, &self.subst, &self.hierarchy)
        } else {
            Self::typeddict_type_equivalent(src_ty, dst_ty)
        }
    }

    pub(super) fn typeddict_update_overwrites_readonly(
        &self,
        dst_name: &str,
        src_name: &str,
    ) -> bool {
        let Some(dst_fields) = self.collect_typeddict_fields(dst_name) else {
            return false;
        };
        let Some(src_fields) = self.collect_typeddict_fields(src_name) else {
            return false;
        };
        dst_fields.iter().any(|(field_name, dst_field)| {
            dst_field.is_readonly
                && src_fields.get(field_name).is_some_and(|src_field| {
                    !matches!(self.subst.resolve_type(&src_field.ty), Type::Never)
                })
        })
    }

    pub(super) fn typeddict_is_top_type(&self, ty: &Type) -> bool {
        matches!(self.subst.resolve_type(ty), Type::Any | Type::Unknown)
    }

    pub(super) fn typeddict_key_literals(&self, expr: &Expr) -> Option<Vec<String>> {
        match &expr.kind {
            ExprKind::Str(value) => Some(vec![value.clone()]),
            ExprKind::Ident(name) => {
                let binding = self.env.lookup(name)?;
                let ty = self.subst.resolve_type(&binding.ty);
                Self::string_literals_from_type(&ty)
            }
            _ => None,
        }
    }
}

impl Checker {
    pub(super) fn typeddict_type_equivalent(a: &Type, b: &Type) -> bool {
        let left = Self::normalize_typeddict_consistency_type(a);
        let right = Self::normalize_typeddict_consistency_type(b);
        Self::assert_type_equivalent(&left, &right)
    }

    pub(super) fn normalize_typeddict_consistency_type(ty: &Type) -> Type {
        match ty {
            Type::Optional(inner) => {
                let inner_norm = Self::normalize_typeddict_consistency_type(inner);
                match inner_norm {
                    Type::Union(mut members) => {
                        if !members.iter().any(|member| *member == Type::None) {
                            members.push(Type::None);
                        }
                        Type::Union(members)
                    }
                    other => Type::Union(vec![other, Type::None]),
                }
            }
            Type::List(inner) => {
                Type::List(Box::new(Self::normalize_typeddict_consistency_type(inner)))
            }
            Type::Set(inner) => {
                Type::Set(Box::new(Self::normalize_typeddict_consistency_type(inner)))
            }
            Type::FrozenSet(inner) => {
                Type::FrozenSet(Box::new(Self::normalize_typeddict_consistency_type(inner)))
            }
            Type::TupleVar(inner) => {
                Type::TupleVar(Box::new(Self::normalize_typeddict_consistency_type(inner)))
            }
            Type::TypeType(inner) => {
                Type::TypeType(Box::new(Self::normalize_typeddict_consistency_type(inner)))
            }
            Type::Dict(key, value) => Type::Dict(
                Box::new(Self::normalize_typeddict_consistency_type(key)),
                Box::new(Self::normalize_typeddict_consistency_type(value)),
            ),
            Type::Mapping(key, value) => Type::Mapping(
                Box::new(Self::normalize_typeddict_consistency_type(key)),
                Box::new(Self::normalize_typeddict_consistency_type(value)),
            ),
            Type::Tuple(items) => Type::Tuple(
                items
                    .iter()
                    .map(Self::normalize_typeddict_consistency_type)
                    .collect(),
            ),
            Type::Union(items) => {
                let mut normalized = Vec::new();
                for item in items {
                    let item_norm = Self::normalize_typeddict_consistency_type(item);
                    if let Type::Union(nested) = item_norm {
                        normalized.extend(nested);
                    } else {
                        normalized.push(item_norm);
                    }
                }
                let mut deduped = Vec::new();
                for item in normalized {
                    if !deduped
                        .iter()
                        .any(|existing| Self::assert_type_equivalent(existing, &item))
                    {
                        deduped.push(item);
                    }
                }
                Type::Union(deduped)
            }
            other => other.clone(),
        }
    }

    pub(super) fn typeddict_covariant_assignable(
        src: &Type,
        dst: &Type,
        subst: &Subst,
        hierarchy: &assignable::ClassHierarchy,
    ) -> bool {
        let src = Self::normalize_typeddict_consistency_type(&subst.resolve_type(src));
        let dst = Self::normalize_typeddict_consistency_type(&subst.resolve_type(dst));
        match (&src, &dst) {
            (Type::Union(items), target) => items
                .iter()
                .all(|item| Self::typeddict_covariant_assignable(item, target, subst, hierarchy)),
            (value, Type::Union(items)) => items
                .iter()
                .any(|item| Self::typeddict_covariant_assignable(value, item, subst, hierarchy)),
            (Type::List(a), Type::List(b))
            | (Type::Set(a), Type::Set(b)) => {
                Self::typeddict_type_equivalent(a, b)
            }
            (Type::FrozenSet(a), Type::FrozenSet(b))
            | (Type::Optional(a), Type::Optional(b))
            | (Type::TupleVar(a), Type::TupleVar(b))
            | (Type::TypeType(a), Type::TypeType(b)) => {
                Self::typeddict_covariant_assignable(a, b, subst, hierarchy)
            }
            (Type::Dict(ka, va), Type::Dict(kb, vb)) => {
                Self::typeddict_type_equivalent(ka, kb)
                    && Self::typeddict_type_equivalent(va, vb)
            }
            (Type::Mapping(ka, va), Type::Mapping(kb, vb))
            | (Type::Dict(ka, va), Type::Mapping(kb, vb)) => {
                Self::typeddict_covariant_assignable(ka, kb, subst, hierarchy)
                    && Self::typeddict_covariant_assignable(va, vb, subst, hierarchy)
            }
            (Type::Tuple(xs), Type::Tuple(ys)) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys.iter()).all(|(x, y)| {
                        Self::typeddict_covariant_assignable(x, y, subst, hierarchy)
                    })
            }
            (Type::Literal(_), Type::Int | Type::Float | Type::Bool | Type::Str | Type::Bytes) => {
                assignable::is_assignable(&src, &dst, subst, hierarchy)
            }
            (Type::List(_), _)
            | (Type::Dict(..), _)
            | (Type::Mapping(..), _)
            | (Type::Set(_), _)
            | (Type::FrozenSet(_), _)
            | (Type::Tuple(_), _)
            | (Type::TupleVar(_), _) => false,
            _ => assignable::is_assignable(&src, &dst, subst, hierarchy),
        }
    }

    pub(super) fn string_literals_from_type(ty: &Type) -> Option<Vec<String>> {
        match ty {
            Type::Literal(LiteralValue::Str(value)) => Some(vec![value.clone()]),
            Type::Union(members) => {
                let mut out = Vec::new();
                for member in members {
                    if let Some(mut values) = Self::string_literals_from_type(member) {
                        out.append(&mut values);
                    } else {
                        return None;
                    }
                }
                Some(out)
            }
            _ => None,
        }
    }
}
