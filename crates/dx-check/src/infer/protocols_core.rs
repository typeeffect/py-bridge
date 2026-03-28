use super::*;

impl Checker {
    pub(super) fn protocol_target_name_from_type(&self, ty: &Type) -> Option<String> {
        match self.subst.resolve_type(ty) {
            Type::TypeType(inner) => match inner.as_ref() {
                Type::Record { name, .. } if self.is_protocol(name) => Some(name.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn instance_protocol_target_name_from_type(&self, ty: &Type) -> Option<String> {
        match self.subst.resolve_type(ty) {
            Type::Record { name, .. } if self.is_protocol(&name) => Some(name),
            _ => None,
        }
    }

    pub(super) fn protocol_value_class_name_from_type(&self, ty: &Type) -> Option<String> {
        match self.subst.resolve_type(ty) {
            Type::Record { name, .. } => Some(name),
            Type::TypeType(inner) => match inner.as_ref() {
                Type::Record { name, .. } => Some(name.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn record_field_map(&self, ty: &Type) -> Option<(String, HashMap<String, Type>)> {
        match self.subst.resolve_type(ty) {
            Type::Record { name, fields } if !fields.is_empty() => {
                let mut field_map = HashMap::new();
                for (field_name, field_ty) in fields {
                    field_map.insert(field_name, field_ty);
                }
                Some((name, field_map))
            }
            _ => None,
        }
    }

    fn type_contains_unresolved_var(ty: &Type) -> bool {
        match ty {
            Type::Var(_) => true,
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::TupleVar(inner)
            | Type::Optional(inner)
            | Type::TypeType(inner) => Self::type_contains_unresolved_var(inner),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                Self::type_contains_unresolved_var(key) || Self::type_contains_unresolved_var(value)
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().any(Self::type_contains_unresolved_var)
            }
            Type::TupleShape(shape) => {
                shape.prefix.iter().any(Self::type_contains_unresolved_var)
                    || shape.suffix.iter().any(Self::type_contains_unresolved_var)
                    || match &shape.middle {
                        Some(TupleMiddle::Unbounded(inner)) => Self::type_contains_unresolved_var(inner),
                        Some(TupleMiddle::TypeVarTuple(_)) => true,
                        None => false,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params.iter().any(Self::type_contains_unresolved_var)
                    || Self::type_contains_unresolved_var(ret)
            }
            Type::Record { fields, .. } => fields
                .iter()
                .any(|(_, field_ty)| Self::type_contains_unresolved_var(field_ty)),
            Type::ValueObject { base, .. } => Self::type_contains_unresolved_var(base),
            _ => false,
        }
    }

    pub(super) fn protocol_type_arg_map(&self, proto_ty: &Type) -> Option<(String, HashMap<TypeVarId, Type>)> {
        let (proto_name, type_args) = self.record_type_args(proto_ty)?;
        let proto_info = self.class_infos.get(&proto_name)?;
        if proto_info.type_params.is_empty() || proto_info.type_params.len() != type_args.len() {
            return None;
        }
        let map = proto_info
            .type_params
            .iter()
            .zip(type_args)
            .map(|(tp, arg)| (tp.id, arg))
            .collect();
        Some((proto_name, map))
    }

    pub(super) fn specialized_protocol_member_requirement_type(&self, proto_ty: &Type, member: &MemberInfo) -> Type {
        let required = self.protocol_instance_member_requirement_type(member);
        if let Some((_, type_arg_map)) = self.protocol_type_arg_map(proto_ty) {
            self.substitute_type_params(&required, &type_arg_map)
        } else {
            required
        }
    }

    fn protocol_annotation_assignable(&self, value: &Type, target: &Type) -> bool {
        let value = self.subst.resolve_type(value);
        let target = self.subst.resolve_type(target);
        if matches!(&target, Type::Record { name, .. } if name == "object") {
            return !matches!(value, Type::Never);
        }
        match (value, target) {
            (Type::List(a), Type::List(b))
            | (Type::Set(a), Type::Set(b))
            | (Type::FrozenSet(a), Type::FrozenSet(b))
            | (Type::TupleVar(a), Type::TupleVar(b))
            | (Type::Optional(a), Type::Optional(b))
            | (Type::TypeType(a), Type::TypeType(b)) => self.protocol_annotation_assignable(&a, &b),
            (Type::Dict(ka, va), Type::Dict(kb, vb))
            | (Type::Mapping(ka, va), Type::Mapping(kb, vb)) => {
                self.protocol_annotation_assignable(&ka, &kb)
                    && self.protocol_annotation_assignable(&va, &vb)
            }
            (Type::Tuple(a), Type::Tuple(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|(value, target)| self.protocol_annotation_assignable(value, target))
            }
            (value, target) => self.is_annotation_assignable_strict(&value, &target),
        }
    }

    pub(super) fn protocol_member_types_compatible(&self, provided: &Type, required: &Type) -> bool {
        let provided = self.subst.resolve_type(provided);
        let required = self.subst.resolve_type(required);
        if Self::type_contains_unresolved_var(&required) {
            return Self::type_equivalent_modulo_vars(&provided, &required);
        }
        match (provided, required) {
            (
                Type::Fun { params: provided_params, ret: provided_ret, .. },
                Type::Fun { params: required_params, ret: required_ret, .. },
            ) => {
                provided_params.len() == required_params.len()
                    && self.protocol_annotation_assignable(provided_ret.as_ref(), required_ret.as_ref())
                    && provided_params
                        .iter()
                        .zip(required_params.iter())
                        .all(|(provided_param, required_param)| {
                            self.protocol_annotation_assignable(required_param, provided_param)
                        })
            }
            (provided, required) => self.protocol_annotation_assignable(&provided, &required),
        }
    }

    fn type_contains_record_name(ty: &Type, target_name: &str) -> bool {
        match ty {
            Type::Record { name, fields } => {
                name == target_name
                    || fields
                        .iter()
                        .any(|(_, field_ty)| Self::type_contains_record_name(field_ty, target_name))
            }
            Type::List(inner)
            | Type::Set(inner)
            | Type::FrozenSet(inner)
            | Type::TupleVar(inner)
            | Type::Optional(inner)
            | Type::TypeType(inner) => Self::type_contains_record_name(inner, target_name),
            Type::Dict(key, value) | Type::Mapping(key, value) => {
                Self::type_contains_record_name(key, target_name)
                    || Self::type_contains_record_name(value, target_name)
            }
            Type::Tuple(items) | Type::Union(items) => {
                items.iter().any(|item| Self::type_contains_record_name(item, target_name))
            }
            Type::TupleShape(shape) => {
                shape.prefix.iter().any(|item| Self::type_contains_record_name(item, target_name))
                    || shape.suffix.iter().any(|item| Self::type_contains_record_name(item, target_name))
                    || match &shape.middle {
                        Some(TupleMiddle::Unbounded(inner)) => Self::type_contains_record_name(inner, target_name),
                        Some(TupleMiddle::TypeVarTuple(_)) => false,
                        None => false,
                    }
            }
            Type::Fun { params, ret, .. } => {
                params.iter().any(|param| Self::type_contains_record_name(param, target_name))
                    || Self::type_contains_record_name(ret, target_name)
            }
            Type::ValueObject { base, .. } => Self::type_contains_record_name(base, target_name),
            _ => false,
        }
    }

    pub(super) fn protocol_supports_strict_instance_check(&self, proto_ty: &Type) -> bool {
        let Type::Record { name: proto_name, .. } = self.subst.resolve_type(proto_ty) else {
            return false;
        };
        let Some(proto_info) = self.class_infos.get(&proto_name) else {
            return false;
        };
        let has_protocol_refs = proto_info.methods.values().any(|member| {
            if member.contains_self_return_type {
                return false;
            }
            let required = self.specialized_protocol_member_requirement_type(proto_ty, member);
            Self::type_contains_record_name(&required, &proto_name)
        }) || proto_info.fields.values().any(|member| {
            let required = self.specialized_protocol_member_requirement_type(proto_ty, member);
            Self::type_contains_record_name(&required, &proto_name)
        });
        if has_protocol_refs {
            return false;
        }
        for member in proto_info.methods.values() {
            let required = self.specialized_protocol_member_requirement_type(proto_ty, member);
            if Self::type_contains_unresolved_var(&required) && !proto_info.type_params.is_empty() {
                return false;
            }
        }
        for member in proto_info.fields.values() {
            let required = self.specialized_protocol_member_requirement_type(proto_ty, member);
            if Self::type_contains_unresolved_var(&required) && !proto_info.type_params.is_empty() {
                return false;
            }
        }
        true
    }

    pub(super) fn instance_class_satisfies_protocol_shallow(&self, class_name: &str, proto_name: &str) -> bool {
        let Some(class_info) = self.class_infos.get(class_name) else {
            return false;
        };
        if class_info.is_protocol && class_name == proto_name {
            return true;
        }
        let proto_methods = self.required_protocol_method_names(proto_name);
        let proto_fields: Vec<String> = self
            .type_defs
            .get(proto_name)
            .map(|td| td.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default();

        let value_methods = self.class_methods.get(class_name).cloned().unwrap_or_default();
        let value_fields: Vec<String> = self
            .type_defs
            .get(class_name)
            .map(|td| td.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default();

        for method in &proto_methods {
            let dataclass_hashable =
                (method == "__hash__").then(|| self.dataclass_synthesized_hashability(class_name)).flatten();
            if matches!(dataclass_hashable, Some(false)) {
                return false;
            }
            let has_method = value_methods.iter().any(|m| m == method)
                || matches!(dataclass_hashable, Some(true));
            let has_field = value_fields.iter().any(|f| f == method);
            if !has_method && !has_field {
                return false;
            }
        }

        let has_init = value_methods.iter().any(|m| m == "__init__");
        if !has_init {
            for field in &proto_fields {
                if field.starts_with('_') {
                    continue;
                }
                let has_method = value_methods.iter().any(|m| m == field);
                let has_field = value_fields.iter().any(|f| f == field);
                if !has_method && !has_field {
                    return false;
                }
            }
        }

        true
    }

    pub(super) fn type_equivalent_modulo_vars(provided: &Type, required: &Type) -> bool {
        fn eq(
            provided: &Type,
            required: &Type,
            req_to_prov: &mut HashMap<TypeVarId, TypeVarId>,
            prov_to_req: &mut HashMap<TypeVarId, TypeVarId>,
        ) -> bool {
            match (provided, required) {
                (Type::Var(prov), Type::Var(req)) => {
                    if let Some(mapped) = req_to_prov.get(req) {
                        return *mapped == *prov;
                    }
                    if let Some(mapped) = prov_to_req.get(prov) {
                        return *mapped == *req;
                    }
                    req_to_prov.insert(*req, *prov);
                    prov_to_req.insert(*prov, *req);
                    true
                }
                (Type::Int, Type::Int)
                | (Type::Float, Type::Float)
                | (Type::Complex, Type::Complex)
                | (Type::Bool, Type::Bool)
                | (Type::Str, Type::Str)
                | (Type::None, Type::None)
                | (Type::Bytes, Type::Bytes)
                | (Type::Any, Type::Any)
                | (Type::Never, Type::Never)
                | (Type::LiteralString, Type::LiteralString)
                | (Type::Unknown, Type::Unknown) => true,
                (Type::Literal(a), Type::Literal(b)) => a == b,
                (Type::List(a), Type::List(b))
                | (Type::Set(a), Type::Set(b))
                | (Type::FrozenSet(a), Type::FrozenSet(b))
                | (Type::TupleVar(a), Type::TupleVar(b))
                | (Type::Optional(a), Type::Optional(b))
                | (Type::TypeType(a), Type::TypeType(b)) => eq(a, b, req_to_prov, prov_to_req),
                (Type::Dict(ka, va), Type::Dict(kb, vb))
                | (Type::Mapping(ka, va), Type::Mapping(kb, vb)) => {
                    eq(ka, kb, req_to_prov, prov_to_req) && eq(va, vb, req_to_prov, prov_to_req)
                }
                (Type::Tuple(a), Type::Tuple(b)) | (Type::Union(a), Type::Union(b)) => {
                    a.len() == b.len()
                        && a.iter()
                            .zip(b.iter())
                            .all(|(x, y)| eq(x, y, req_to_prov, prov_to_req))
                }
                (
                    Type::Fun { params: pa, ret: ra, .. },
                    Type::Fun { params: pb, ret: rb, .. },
                ) => {
                    pa.len() == pb.len()
                        && pa
                            .iter()
                            .zip(pb.iter())
                            .all(|(x, y)| eq(x, y, req_to_prov, prov_to_req))
                        && eq(ra, rb, req_to_prov, prov_to_req)
                }
                (
                    Type::Record { name: na, fields: fa },
                    Type::Record { name: nb, fields: fb },
                ) => {
                    na == nb
                        && fa.len() == fb.len()
                        && fa.iter().zip(fb.iter()).all(|((n1, t1), (n2, t2))| {
                            n1 == n2 && eq(t1, t2, req_to_prov, prov_to_req)
                        })
                }
                (
                    Type::ValueObject { name: na, base: ba },
                    Type::ValueObject { name: nb, base: bb },
                ) => na == nb && eq(ba, bb, req_to_prov, prov_to_req),
                _ => false,
            }
        }

        let mut req_to_prov = HashMap::new();
        let mut prov_to_req = HashMap::new();
        eq(provided, required, &mut req_to_prov, &mut prov_to_req)
    }

    pub(super) fn module_protocol_conforms(
        &self,
        module_name: &str,
        module_fields: &HashMap<String, Type>,
        proto_name: &str,
    ) -> Result<(), String> {
        let Some(proto_info) = self.class_infos.get(proto_name) else {
            return Ok(());
        };

        for (method_name, proto_member) in &proto_info.methods {
            if method_name == "__init__" || method_name.starts_with('_') {
                continue;
            }
            let Some(provided_ty) = module_fields.get(method_name) else {
                return Err(format!(
                    "'{}' missing method '{}' required by protocol '{}'",
                    module_name, method_name, proto_name
                ));
            };
            let required = self.protocol_instance_member_requirement_type(proto_member);
            let provided = self.subst.resolve_type(provided_ty);
            let required_resolved = self.subst.resolve_type(&required);
            let method_ok = match (provided.clone(), required_resolved.clone()) {
                (
                    Type::Fun { params: provided_params, ret: provided_ret, .. },
                    Type::Fun { params: required_params, ret: required_ret, .. },
                ) => {
                    provided_params.len() == required_params.len()
                        && assignable::is_assignable(
                            provided_ret.as_ref(),
                            required_ret.as_ref(),
                            &self.subst,
                            &self.hierarchy,
                        )
                        && provided_params
                            .iter()
                            .zip(required_params.iter())
                            .all(|(provided_param, required_param)| {
                                assignable::is_assignable(
                                    required_param,
                                    provided_param,
                                    &self.subst,
                                    &self.hierarchy,
                                )
                            })
                }
                _ => assignable::is_assignable(
                    &provided,
                    &required_resolved,
                    &self.subst,
                    &self.hierarchy,
                ),
            };
            if !method_ok {
                return Err(format!(
                    "'{}' missing method '{}' required by protocol '{}'",
                    module_name, method_name, proto_name
                ));
            }
        }

        for (field_name, proto_field) in &proto_info.fields {
            if field_name.starts_with('_') {
                continue;
            }
            let Some(provided_ty) = module_fields.get(field_name) else {
                return Err(format!(
                    "'{}' missing attribute '{}' required by protocol '{}'",
                    module_name, field_name, proto_name
                ));
            };
            if !assignable::is_assignable(provided_ty, &proto_field.ty, &self.subst, &self.hierarchy) {
                return Err(format!(
                    "'{}' missing attribute '{}' required by protocol '{}'",
                    module_name, field_name, proto_name
                ));
            }
        }

        Ok(())
    }

    pub(super) fn class_object_name_from_type(&self, ty: &Type) -> Option<String> {
        match self.subst.resolve_type(ty) {
            Type::TypeType(inner) => match inner.as_ref() {
                Type::Record { name, .. } => Some(name.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn concrete_protocol_metatype_mismatch(
        &self,
        expected_ty: &Type,
        actual_ty: &Type,
    ) -> bool {
        let Type::TypeType(expected_inner) = self.subst.resolve_type(expected_ty) else {
            return false;
        };
        let Type::Record { name: expected_name, .. } = expected_inner.as_ref() else {
            return false;
        };
        if !self
            .class_infos
            .get(expected_name)
            .is_some_and(|info| info.is_protocol)
        {
            return false;
        }
        let Some(actual_name) = self.class_object_name_from_type(actual_ty) else {
            return false;
        };
        self.class_infos
            .get(&actual_name)
            .is_some_and(|info| info.is_protocol)
    }

    pub(super) fn call_end_span(&self, span: Span) -> Span {
        Span::new(span.end.saturating_sub(1), span.end, span.file_id)
    }

    pub(super) fn report_deprecated_class_usage(&mut self, func: &Expr, span: Span) {
        if let ExprKind::Ident(name) = &func.kind
            && self.deprecated_names.contains(name)
        {
            self.errors.push(TypeError::other(
                format!("use of deprecated symbol '{}'", name),
                span,
            ));
            return;
        }

        if let ExprKind::Member { obj, field } = &func.kind
            && let ExprKind::Ident(module_name) = &obj.kind
            && let Some(path) = self.module_alias_paths.get(module_name).cloned()
            && let Some(exports) = self.load_local_module_exports(&path)
            && let Some(export) = exports.get(field)
            && export.is_deprecated
        {
            self.errors.push(TypeError::other(
                format!("use of deprecated attribute '{}.{}'", module_name, field),
                span,
            ));
        }
    }

    fn class_object_method_access_type(&self, member: &MemberInfo) -> Type {
        let resolved = self.subst.resolve_type(&member.ty);
        match resolved {
            Type::Fun { mut params, effect, ret } => {
                if member.is_static {
                    Type::Fun { params, effect, ret }
                } else if member.is_classmethod && !params.is_empty() {
                    params.remove(0);
                    Type::Fun { params, effect, ret }
                } else {
                    Type::Fun { params, effect, ret }
                }
            }
            other => other,
        }
    }

    fn instance_member_access_type(&self, member: &MemberInfo) -> Type {
        if member.is_property {
            let resolved = self.subst.resolve_type(&member.ty);
            if let Type::Fun { ret, .. } = resolved {
                return *ret;
            }
            return resolved;
        }
        let resolved = self.subst.resolve_type(&member.ty);
        match resolved {
            Type::Fun { mut params, effect, ret } => {
                if !member.is_static && !params.is_empty() {
                    params.remove(0);
                }
                Type::Fun { params, effect, ret }
            }
            other => other,
        }
    }

    fn class_field_is_mutable(&self, class_name: &str, member: &MemberInfo) -> bool {
        if member.is_classvar || member.is_property || member.is_final {
            return false;
        }
        let Some(class_info) = self.class_infos.get(class_name) else {
            return true;
        };
        !class_info.is_namedtuple && !class_info.dataclass_frozen
    }

    pub(super) fn protocol_field_types_compatible(&self, provided: &Type, required: &Type, mutable: bool) -> bool {
        if mutable {
            Self::type_equivalent_modulo_vars(provided, required)
        } else {
            self.protocol_member_types_compatible(provided, required)
        }
    }

    pub(super) fn protocol_mutable_field_annotation_compatible(
        &self,
        provided_member: &MemberInfo,
        required_member: &MemberInfo,
    ) -> bool {
        let Some(required_outer) = required_member.declared_type_name.as_deref() else {
            return true;
        };
        let Some(provided_outer) = provided_member.declared_type_name.as_deref() else {
            return true;
        };
        let required_is_abstract_sequence =
            matches!(required_outer, "Sequence" | "Iterable" | "Iterator");
        let provided_is_mutable_concrete =
            matches!(provided_outer, "list" | "List" | "MutableSequence");
        !(required_is_abstract_sequence && provided_is_mutable_concrete)
    }

    pub(super) fn effective_member_is_classvar(&self, member: &MemberInfo) -> bool {
        member.is_classvar
            || member
                .declared_type_name
                .as_ref()
                .is_some_and(|name| self.classvar_names.contains(name))
    }

    pub(super) fn protocol_method_signature_compatible(
        &self,
        class_name: &str,
        value_member: &MemberInfo,
        proto_name: &str,
        proto_member: &MemberInfo,
        method_name: &str,
    ) -> bool {
        let value_meta = self.method_meta.get(&format!("{}.{}", class_name, method_name));
        let proto_meta = self.method_meta.get(&format!("{}.{}", proto_name, method_name));
        let Some(value_meta) = value_meta else {
            return false;
        };
        let Some(proto_meta) = proto_meta else {
            return false;
        };
        let value_drop_first = !value_member.is_static && !value_member.is_classmethod;
        let proto_drop_first = !proto_member.is_static && !proto_member.is_classmethod;
        let Some(source_sig) = self.callable_signature_from_fun(&value_member.ty, value_meta, value_drop_first) else {
            return false;
        };
        let Some(target_sig) = self.callable_signature_from_fun(&proto_member.ty, proto_meta, proto_drop_first) else {
            return false;
        };
        self.callable_signature_subtype(&source_sig, &target_sig)
            && self.protocol_callable_parameter_names_compatible(&source_sig, &target_sig)
    }

    pub(super) fn protocol_method_signature_requires_strict_check(
        &self,
        class_name: &str,
        value_member: &MemberInfo,
        proto_name: &str,
        proto_member: &MemberInfo,
        method_name: &str,
    ) -> bool {
        if value_member.is_static || value_member.is_classmethod || proto_member.is_static || proto_member.is_classmethod {
            return false;
        }
        let value_meta = match self.method_meta.get(&format!("{}.{}", class_name, method_name)) {
            Some(meta) => meta,
            None => return false,
        };
        let proto_meta = match self.method_meta.get(&format!("{}.{}", proto_name, method_name)) {
            Some(meta) => meta,
            None => return false,
        };
        let Some(source_sig) = self.callable_signature_from_fun(&value_member.ty, value_meta, true) else {
            return false;
        };
        let Some(target_sig) = self.callable_signature_from_fun(&proto_member.ty, proto_meta, true) else {
            return false;
        };
        let has_flexible_kinds = |sig: &CallableSignature| {
            sig.params.iter().any(|param| matches!(param.kind, ParamKind::Args | ParamKind::Kwargs))
        };
        !has_flexible_kinds(&source_sig) && !has_flexible_kinds(&target_sig)
    }

    fn self_return_type_matches_receiver(&self, provided_ret: &Type, receiver_ty: &Type) -> bool {
        match self.subst.resolve_type(provided_ret) {
            Type::Unknown | Type::Var(_) => true,
            Type::Union(items) => items
                .iter()
                .all(|item| self.self_return_type_matches_receiver(item, receiver_ty)),
            Type::Record { name, .. } => {
                let Type::Record {
                    name: receiver_name, ..
                } = self.subst.resolve_type(receiver_ty)
                else {
                    return false;
                };
                name == receiver_name || self.hierarchy.is_subclass(&name, &receiver_name)
            }
            other => assignable::is_assignable(&other, receiver_ty, &self.subst, &self.hierarchy),
        }
    }

    pub(super) fn protocol_callable_parameter_names_compatible(
        &self,
        source: &CallableSignature,
        target: &CallableSignature,
    ) -> bool {
        let mut source_consumed = vec![false; source.params.len()];
        let mut positional_cursor = 0usize;

        for target_param in &target.params {
            match target_param.kind {
                ParamKind::PositionalOnly => {
                    let Some(idx) =
                        self.next_source_positional_match(source, &source_consumed, positional_cursor)
                    else {
                        return false;
                    };
                    source_consumed[idx] = true;
                    positional_cursor = idx + 1;
                }
                ParamKind::Positional => {
                    let Some(idx) =
                        self.next_source_positional_match(source, &source_consumed, positional_cursor)
                    else {
                        return false;
                    };
                    let source_param = &source.params[idx];
                    if source_param.name != target_param.name {
                        return false;
                    }
                    source_consumed[idx] = true;
                    positional_cursor = idx + 1;
                }
                ParamKind::KeywordOnly => {
                    let Some(idx) = source.params.iter().enumerate().find_map(|(idx, source_param)| {
                        (!source_consumed[idx]
                            && source_param.name == target_param.name
                            && matches!(source_param.kind, ParamKind::Positional | ParamKind::KeywordOnly))
                        .then_some(idx)
                    }) else {
                        return false;
                    };
                    source_consumed[idx] = true;
                }
                ParamKind::Args | ParamKind::Kwargs => {}
            }
        }

        true
    }

    pub(super) fn protocol_has_field_only_requirements(&self, proto_name: &str) -> bool {
        let Some(proto_info) = self.class_infos.get(proto_name) else {
            return false;
        };
        !proto_info.fields.is_empty()
            && proto_info.type_params.is_empty()
            && proto_info
                .methods
                .keys()
                .all(|name| name == "__init__" || name.starts_with('_'))
    }

    pub(super) fn protocol_instance_member_requirement_type(&self, member: &MemberInfo) -> Type {
        if member.is_property {
            let resolved = self.subst.resolve_type(&member.ty);
            if let Type::Fun { ret, .. } = resolved {
                return *ret;
            }
            return resolved;
        }
        let resolved = self.subst.resolve_type(&member.ty);
        match resolved {
            Type::Fun { mut params, effect, ret } => {
                if !member.is_static && !member.is_classmethod && !params.is_empty() {
                    params.remove(0);
                }
                Type::Fun { params, effect, ret }
            }
            other => other,
        }
    }

    pub(super) fn lookup_class_method_member<'a>(
        &'a self,
        class_name: &str,
        method_name: &str,
    ) -> Option<&'a MemberInfo> {
        fn lookup<'a>(
            this: &'a Checker,
            class_name: &str,
            method_name: &str,
            seen: &mut HashSet<String>,
        ) -> Option<&'a MemberInfo> {
            if !seen.insert(class_name.to_string()) {
                return None;
            }
            let class_info = this.class_infos.get(class_name)?;
            if let Some(member) = class_info.methods.get(method_name) {
                return Some(member);
            }
            for base in &class_info.bases {
                if let Some(member) = lookup(this, base, method_name, seen) {
                    return Some(member);
                }
            }
            None
        }
        let mut seen = HashSet::new();
        lookup(self, class_name, method_name, &mut seen)
    }

    pub(super) fn lookup_class_field_member<'a>(
        &'a self,
        class_name: &str,
        field_name: &str,
    ) -> Option<&'a MemberInfo> {
        fn lookup<'a>(
            this: &'a Checker,
            class_name: &str,
            field_name: &str,
            seen: &mut HashSet<String>,
        ) -> Option<&'a MemberInfo> {
            if !seen.insert(class_name.to_string()) {
                return None;
            }
            let class_info = this.class_infos.get(class_name)?;
            if let Some(member) = class_info.fields.get(field_name) {
                return Some(member);
            }
            for base in &class_info.bases {
                if let Some(member) = lookup(this, base, field_name, seen) {
                    return Some(member);
                }
            }
            None
        }
        let mut seen = HashSet::new();
        lookup(self, class_name, field_name, &mut seen)
    }

    pub(super) fn class_init_assigns_field(&self, class: &ClassDef, field_name: &str) -> bool {
        fn body_assigns_field(stmts: &[Stmt], field_name: &str) -> bool {
            for stmt in stmts {
                match &stmt.kind {
                    StmtKind::Reassign { target, .. } | StmtKind::AnnReassign { target, .. } => {
                        if let ExprKind::Member { obj, field } = &target.kind
                            && field == field_name
                            && matches!(&obj.kind, ExprKind::Ident(name) if name == "self")
                        {
                            return true;
                        }
                    }
                    StmtKind::If { branches, else_body } => {
                        if branches.iter().any(|(_, body)| body_assigns_field(body, field_name))
                            || else_body.as_ref().is_some_and(|body| body_assigns_field(body, field_name))
                        {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            false
        }

        class.body.iter().any(|stmt| match &stmt.kind {
            StmtKind::FunDef(fun) if fun.name == "__init__" => body_assigns_field(&fun.body, field_name),
            StmtKind::Decorated { inner, .. } => match &inner.kind {
                StmtKind::FunDef(fun) if fun.name == "__init__" => body_assigns_field(&fun.body, field_name),
                _ => false,
            },
            _ => false,
        })
    }

    pub(super) fn class_object_satisfies_protocol(
        &self,
        class_name: &str,
        proto_ty: &Type,
        require_concrete: bool,
    ) -> bool {
        let Type::Record { name: proto_name, .. } = self.subst.resolve_type(proto_ty) else {
            return false;
        };
        let Some(class_info) = self.class_infos.get(class_name) else {
            return false;
        };
        let Some(proto_info) = self.class_infos.get(&proto_name) else {
            return false;
        };

        if require_concrete && class_info.is_protocol {
            return false;
        }

        for (method_name, proto_member) in &proto_info.methods {
            if method_name == "__init__" || method_name.starts_with('_') {
                continue;
            }
            let Some(value_member) = class_info.methods.get(method_name) else {
                return false;
            };
            if proto_member.is_property || value_member.is_property {
                return false;
            }
            let required = self.specialized_protocol_member_requirement_type(proto_ty, proto_member);
            let provided = self.class_object_method_access_type(value_member);
            if !self.protocol_member_types_compatible(&provided, &required) {
                return false;
            }
        }

        for (field_name, proto_field) in &proto_info.fields {
            if field_name.starts_with('_') {
                continue;
            }
            if self.effective_member_is_classvar(proto_field) {
                return false;
            }
            let value_field = if let Some(field) = class_info.fields.get(field_name) {
                if self.effective_member_is_classvar(field) {
                    Some(field)
                } else {
                    None
                }
            } else if let Some(meta_name) = &class_info.metaclass_name {
                self.class_infos
                    .get(meta_name)
                    .and_then(|meta_info| meta_info.fields.get(field_name))
            } else {
                None
            };
            let Some(value_field) = value_field else {
                return false;
            };
            let required = self.specialized_protocol_member_requirement_type(proto_ty, proto_field);
            if !self.protocol_member_types_compatible(&value_field.ty, &required) {
                return false;
            }
        }

        true
    }

    pub(super) fn instance_class_satisfies_protocol(
        &self,
        value_ty: &Type,
        class_name: &str,
        proto_ty: &Type,
    ) -> bool {
        let Type::Record { name: proto_name, .. } = self.subst.resolve_type(proto_ty) else {
            return false;
        };
        let Some(class_info) = self.class_infos.get(class_name) else {
            return false;
        };
        if class_info.is_protocol {
            return self.protocol_definition_satisfies_protocol(value_ty, class_name, proto_ty);
        }
        let Some(proto_info) = self.class_infos.get(&proto_name) else {
            return false;
        };

        for method_name in self.required_protocol_method_names(&proto_name) {
            let Some(mut required) =
                self.protocol_method_requirement_type(proto_ty, &proto_name, &method_name)
            else {
                return false;
            };
            if method_name == "__hash__"
                && let Some(hashable) = self.dataclass_synthesized_hashability(class_name)
            {
                if !hashable {
                    return false;
                }
                let provided = Type::Fun {
                    params: vec![],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Int),
                };
                if !self.protocol_member_types_compatible(&provided, &required) {
                    return false;
                }
                continue;
            }
            let proto_member = self.lookup_class_method_member(&proto_name, &method_name);
            if let Some(proto_member) = proto_member {
                required = self.rebind_member_self_type(proto_member, &required, value_ty);
            }
            if proto_member.is_some_and(|member| member.is_property) {
                let Some(proto_member) = proto_member else {
                    return false;
                };
                let proto_requires_mutable = proto_member.has_setter;
                if let Some(value_member) = self.lookup_class_method_member(class_name, &method_name) {
                    if !value_member.is_property {
                        return false;
                    }
                    if proto_requires_mutable && !value_member.has_setter {
                        return false;
                    }
                    let provided = self.instance_member_access_type(value_member);
                    if proto_requires_mutable
                        && !self.protocol_mutable_field_annotation_compatible(value_member, proto_member)
                    {
                        return false;
                    }
                    if !self.protocol_field_types_compatible(&provided, &required, proto_requires_mutable) {
                        return false;
                    }
                } else if let Some(value_field) = self.lookup_class_field_member(class_name, &method_name) {
                    if value_field.is_classvar {
                        return false;
                    }
                    if proto_requires_mutable && !self.class_field_is_mutable(class_name, value_field) {
                        return false;
                    }
                    if proto_requires_mutable
                        && !self.protocol_mutable_field_annotation_compatible(value_field, proto_member)
                    {
                        return false;
                    }
                    if !self.protocol_field_types_compatible(&value_field.ty, &required, proto_requires_mutable) {
                        return false;
                    }
                } else {
                    return false;
                }
            } else {
                let Some(value_member) = self.lookup_class_method_member(class_name, &method_name) else {
                    return false;
                };
                let provided = self.rebind_member_self_type(
                    value_member,
                    &self.instance_member_access_type(value_member),
                    value_ty,
                );
                if let Some(proto_member) = proto_member {
                    if proto_member.contains_self_return_type
                        && let Type::Fun { ret, .. } = self.subst.resolve_type(&provided)
                        && !self.self_return_type_matches_receiver(ret.as_ref(), value_ty)
                    {
                        return false;
                    }
                    if !proto_member.is_deprecated && value_member.is_deprecated {
                        return false;
                    }
                    let has_signature_meta = self
                        .method_meta
                        .contains_key(&format!("{}.{}", class_name, method_name))
                        && self
                            .method_meta
                            .contains_key(&format!("{}.{}", proto_name, method_name));
                    let signatures_ok = self.protocol_method_signature_compatible(
                        class_name,
                        value_member,
                        &proto_name,
                        proto_member,
                        &method_name,
                    );
                    let require_strict_signature = has_signature_meta
                        && self.protocol_method_signature_requires_strict_check(
                            class_name,
                            value_member,
                            &proto_name,
                            proto_member,
                            &method_name,
                        );
                    if require_strict_signature {
                        if !signatures_ok {
                            return false;
                        }
                    } else if !self.protocol_member_types_compatible(&provided, &required) {
                        return false;
                    }
                } else if !self.protocol_member_types_compatible(&provided, &required) {
                    return false;
                }
            }
        }

        for (field_name, proto_field) in &proto_info.fields {
            if field_name.starts_with('_') {
                continue;
            }
            let Some(value_field) = self.lookup_class_field_member(class_name, field_name) else {
                return false;
            };
            if self.effective_member_is_classvar(proto_field)
                != self.effective_member_is_classvar(value_field)
            {
                return false;
            }
            let required = self.rebind_member_self_type(
                proto_field,
                &self.specialized_protocol_member_requirement_type(proto_ty, proto_field),
                value_ty,
            );
            if !self.protocol_mutable_field_annotation_compatible(value_field, proto_field) {
                return false;
            }
            if !self.protocol_field_types_compatible(&value_field.ty, &required, true) {
                return false;
            }
        }

        true
    }

    /// Check if `value_ty` structurally conforms to a Protocol.
    /// Reports an error for the first missing method.
    pub(super) fn check_protocol_conformance_mut(&mut self, value_ty: &Type, proto_ty: &Type, span: Span) {
        let Type::Record { name: proto_name, .. } = self.subst.resolve_type(proto_ty) else {
            return;
        };
        if let Type::Fun { .. } = value_ty {
            return;
        }
        if let Some(value_class) = self.class_object_name_from_type(value_ty) {
            if !self.class_object_satisfies_protocol(&value_class, proto_ty, false) {
                self.errors.push(TypeError::other(
                    format!("'{}' does not satisfy protocol '{}'", value_class, proto_name),
                    span,
                ));
            }
            return;
        }

        if let Some((value_name, value_fields)) = self.record_field_map(value_ty) {
            if !self.class_infos.contains_key(&value_name) {
                if let Err(message) = self.module_protocol_conforms(&value_name, &value_fields, &proto_name) {
                    self.errors.push(TypeError::other(message, span));
                }
                return;
            }
        }

        let resolved = self.subst.resolve_type(value_ty);

        // Skip check for Unknown, Var, primitives (can't verify members)
        let value_class = match &resolved {
            Type::Record { name, .. } => name.clone(),
            Type::Unknown | Type::Var(_) => return,
            _ => return, // primitives — can't check protocol conformance
        };

        let value_is_protocol = self
            .class_infos
            .get(&value_class)
            .is_some_and(|info| info.is_protocol);
        let use_strict_instance_check = value_is_protocol
            || self.protocol_supports_strict_instance_check(proto_ty)
            || self.protocol_has_field_only_requirements(&proto_name);
        let ok = if use_strict_instance_check {
            let strict_ok = self.instance_class_satisfies_protocol(value_ty, &value_class, proto_ty);
            if !strict_ok
                && self.protocol_has_plain_instance_fields(&proto_name)
                && self.class_infos.get(&value_class).is_some_and(|info| info.has_explicit_init)
            {
                self.instance_class_satisfies_protocol_shallow(&value_class, &proto_name)
            } else {
                strict_ok
            }
        } else {
            self.instance_class_satisfies_protocol_shallow(&value_class, &proto_name)
        };
        if !ok {
            self.errors.push(TypeError::other(
                format!("'{}' does not satisfy protocol '{}'", value_class, proto_name),
                span,
            ));
        }
    }

    // Check if a type structurally conforms to a protocol.
}
