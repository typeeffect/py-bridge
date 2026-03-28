use super::*;

impl Checker {
    pub(super) fn protocol_member_is_skippable(name: &str) -> bool {
        name == "__init__" || (name.starts_with('_') && !(name.starts_with("__") && name.ends_with("__")))
    }

    fn known_protocol_base_method_names(&self, base_name: &str) -> &'static [&'static str] {
        match base_name {
            "Sized" => &["__len__"],
            _ => &[],
        }
    }

    fn known_protocol_base_method_requirement_type(
        &self,
        base_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        match (base_name, method_name) {
            ("Sized", "__len__") => Some(Type::Fun {
                params: vec![],
                effect: EffectRow::Empty,
                ret: Box::new(Type::Int),
            }),
            _ => None,
        }
    }

    pub(super) fn required_protocol_method_names(&self, proto_name: &str) -> Vec<String> {
        fn visit(this: &Checker, class_name: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
            if !seen.insert(class_name.to_string()) {
                return;
            }
            let Some(class_info) = this.class_infos.get(class_name) else {
                return;
            };
            for method_name in class_info.methods.keys() {
                if !Checker::protocol_member_is_skippable(method_name) && !out.contains(method_name) {
                    out.push(method_name.clone());
                }
            }
            for base in &class_info.bases {
                if let Some(base_info) = this.class_infos.get(base) {
                    if base_info.is_protocol {
                        visit(this, base, seen, out);
                    }
                } else if this.is_known_protocol_base_name(base) {
                    for method_name in this.known_protocol_base_method_names(base) {
                        if !out.iter().any(|existing| existing == method_name) {
                            out.push((*method_name).to_string());
                        }
                    }
                }
            }
        }

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        visit(self, proto_name, &mut seen, &mut out);
        out
    }

    pub(super) fn protocol_method_requirement_type(
        &self,
        proto_ty: &Type,
        proto_name: &str,
        method_name: &str,
    ) -> Option<Type> {
        if let Some(member) = self.lookup_class_method_member(proto_name, method_name) {
            return Some(self.specialized_protocol_member_requirement_type(proto_ty, member));
        }

        fn visit(this: &Checker, class_name: &str, method_name: &str, seen: &mut HashSet<String>) -> Option<Type> {
            if !seen.insert(class_name.to_string()) {
                return None;
            }
            let class_info = this.class_infos.get(class_name)?;
            for base in &class_info.bases {
                if let Some(base_info) = this.class_infos.get(base) {
                    if base_info.is_protocol {
                        if let Some(required) = visit(this, base, method_name, seen) {
                            return Some(required);
                        }
                    }
                } else if let Some(required) =
                    this.known_protocol_base_method_requirement_type(base, method_name)
                {
                    return Some(required);
                }
            }
            None
        }

        let mut seen = HashSet::new();
        visit(self, proto_name, method_name, &mut seen)
    }

    pub(super) fn protocol_param_declared_variances(
        &self,
        class: &ClassDef,
    ) -> Vec<(String, Variance)> {
        if !class.type_params.is_empty() {
            return class
                .type_params
                .iter()
                .map(|tp| {
                    (
                        tp.trim_start_matches('*').trim_start_matches('*').to_string(),
                        Variance::Inferred,
                    )
                })
                .collect();
        }
        self.class_infos
            .get(&class.name)
            .map(|info| {
                info.type_params
                    .iter()
                    .map(|tp| {
                        let variance = self
                            .type_vars
                            .get(tp.name.as_str())
                            .and_then(|(id, _)| self.type_var_defs.get(id))
                            .map(|def| def.variance)
                            .unwrap_or(tp.variance);
                        (tp.name.clone(), variance)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn protocol_inferred_variances_from_body(&self, class: &ClassDef) -> Vec<Variance> {
        let declared = self.protocol_param_declared_variances(class);
        if declared.is_empty() {
            return vec![];
        }
        let mut inferred = vec![Variance::Inferred; declared.len()];
        let mut any_use = vec![false; declared.len()];
        for stmt in &class.body {
            if let StmtKind::Assign {
                type_annot: Some(annot),
                ..
            } = &stmt.kind
            {
                for (idx, (param_name, _)) in declared.iter().enumerate() {
                    let use_var =
                        self.protocol_annot_variance_use(annot, param_name, Variance::Invariant);
                    if !matches!(use_var, Variance::Inferred) {
                        any_use[idx] = true;
                        inferred[idx] = Self::merge_variance_use(inferred[idx], use_var);
                    }
                }
            }
            let (fun, is_property, is_setter) = match &stmt.kind {
                StmtKind::FunDef(fun) => (Some(fun), false, false),
                StmtKind::Decorated { decorators, inner } => {
                    let StmtKind::FunDef(fun) = &inner.kind else {
                        continue;
                    };
                    let mut is_property = false;
                    let mut is_setter = false;
                    for decorator in decorators {
                        match &decorator.kind {
                            ExprKind::Ident(name) if name == "property" => is_property = true,
                            ExprKind::Member { field, .. } if field == "setter" => {
                                is_setter = true
                            }
                            _ => {}
                        }
                    }
                    (Some(fun), is_property, is_setter)
                }
                _ => (None, false, false),
            };
            let Some(fun) = fun else {
                continue;
            };
            for (idx, (param_name, _)) in declared.iter().enumerate() {
                if let Some(ret) = &fun.return_type {
                    let use_var =
                        self.protocol_annot_variance_use(ret, param_name, Variance::Covariant);
                    if !matches!(use_var, Variance::Inferred) {
                        any_use[idx] = true;
                        inferred[idx] = Self::merge_variance_use(inferred[idx], use_var);
                    }
                }
                if fun.name == "__init__" {
                    continue;
                }
                let param_start =
                    if !fun.params.is_empty() && matches!(fun.params[0].name.as_str(), "self" | "cls")
                    {
                        1
                    } else {
                        0
                    };
                for param in fun.params.iter().skip(param_start) {
                    let Some(annot) = &param.type_annot else {
                        continue;
                    };
                    let variance_position = if is_property && !is_setter {
                        Variance::Covariant
                    } else {
                        Variance::Contravariant
                    };
                    let use_var =
                        self.protocol_annot_variance_use(annot, param_name, variance_position);
                    if !matches!(use_var, Variance::Inferred) {
                        any_use[idx] = true;
                        inferred[idx] = Self::merge_variance_use(inferred[idx], use_var);
                    }
                }
            }
        }
        for (idx, variance) in inferred.iter_mut().enumerate() {
            if !any_use[idx] {
                *variance = Variance::Covariant;
            } else if matches!(variance, Variance::Inferred) {
                *variance = Variance::Invariant;
            }
        }
        inferred
    }

    pub(super) fn protocol_variance_use_spans(
        &self,
        class: &ClassDef,
        param_names: &[String],
    ) -> Vec<(Vec<Span>, Vec<Span>)> {
        let mut out = vec![(Vec::new(), Vec::new()); param_names.len()];
        for stmt in &class.body {
            if let StmtKind::Assign {
                type_annot: Some(annot),
                ..
            } = &stmt.kind
            {
                for (idx, param_name) in param_names.iter().enumerate() {
                    let singleton = HashSet::from([param_name.as_str()]);
                    if Self::annot_contains_named_type_param(annot, &singleton) {
                        out[idx].0.push(annot.span);
                        out[idx].1.push(annot.span);
                    }
                }
            }
            let (fun, is_property, is_setter) = match &stmt.kind {
                StmtKind::FunDef(fun) => (Some(fun), false, false),
                StmtKind::Decorated { decorators, inner } => {
                    let StmtKind::FunDef(fun) = &inner.kind else {
                        continue;
                    };
                    let mut is_property = false;
                    let mut is_setter = false;
                    for decorator in decorators {
                        match &decorator.kind {
                            ExprKind::Ident(name) if name == "property" => is_property = true,
                            ExprKind::Member { field, .. } if field == "setter" => {
                                is_setter = true
                            }
                            _ => {}
                        }
                    }
                    (Some(fun), is_property, is_setter)
                }
                _ => (None, false, false),
            };
            let Some(fun) = fun else {
                continue;
            };
            for (idx, param_name) in param_names.iter().enumerate() {
                let singleton = HashSet::from([param_name.as_str()]);
                if let Some(ret) = &fun.return_type
                    && Self::annot_contains_named_type_param(ret, &singleton)
                {
                    out[idx].0.push(ret.span);
                }
                if fun.name == "__init__" {
                    continue;
                }
                let param_start =
                    if !fun.params.is_empty() && matches!(fun.params[0].name.as_str(), "self" | "cls")
                    {
                        1
                    } else {
                        0
                    };
                for param in fun.params.iter().skip(param_start) {
                    if let Some(annot) = &param.type_annot
                        && Self::annot_contains_named_type_param(annot, &singleton)
                    {
                        if is_property && !is_setter {
                            out[idx].0.push(annot.span);
                        } else {
                            out[idx].1.push(annot.span);
                        }
                    }
                }
            }
        }
        out
    }

    fn compose_variance_position(outer: Variance, inner: Variance) -> Variance {
        match (outer, inner) {
            (Variance::Invariant, _) | (_, Variance::Invariant) => Variance::Invariant,
            (Variance::Covariant, x) => x,
            (Variance::Contravariant, Variance::Covariant) => Variance::Contravariant,
            (Variance::Contravariant, Variance::Contravariant) => Variance::Covariant,
            (Variance::Contravariant, Variance::Inferred) => Variance::Inferred,
            (Variance::Inferred, x) => x,
        }
    }

    pub(super) fn protocol_annot_variance_use(
        &self,
        annot: &TypeAnnot,
        param_name: &str,
        position: Variance,
    ) -> Variance {
        match &annot.kind {
            TypeAnnotKind::Named(name) => {
                if name == param_name || name.strip_prefix('*') == Some(param_name) {
                    position
                } else {
                    Variance::Inferred
                }
            }
            TypeAnnotKind::StringExpr(text) => {
                let singleton = HashSet::from([param_name]);
                if Self::string_type_expr_contains_named_type_param(text, &singleton) {
                    position
                } else {
                    Variance::Inferred
                }
            }
            TypeAnnotKind::Subscript { name, args } => {
                let arg_variances: Vec<Variance> = match name.as_str() {
                    "Sequence" | "Iterator" | "Iterable" | "type" | "Type" | "tuple" => {
                        vec![Variance::Covariant; args.len()]
                    }
                    "list" | "List" | "MutableSequence" | "set" | "Set" | "MutableSet" => {
                        vec![Variance::Invariant; args.len()]
                    }
                    "dict" | "Dict" | "Mapping" | "MutableMapping" => {
                        vec![Variance::Invariant; args.len()]
                    }
                    "ClassVar" | "Final" | "Required" | "NotRequired" | "ReadOnly"
                    | "Annotated" => {
                        let mut vars = vec![Variance::Covariant];
                        vars.resize(args.len(), Variance::Inferred);
                        vars
                    }
                    _ => vec![Variance::Covariant; args.len()],
                };
                args.iter()
                    .zip(arg_variances.iter())
                    .fold(Variance::Inferred, |acc, (arg, inner)| {
                        Self::merge_variance_use(
                            acc,
                            self.protocol_annot_variance_use(
                                arg,
                                param_name,
                                Self::compose_variance_position(position, *inner),
                            ),
                        )
                    })
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => {
                items.iter().fold(Variance::Inferred, |acc, item| {
                    Self::merge_variance_use(
                        acc,
                        self.protocol_annot_variance_use(item, param_name, position),
                    )
                })
            }
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.protocol_annot_variance_use(inner, param_name, position)
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                let param_pos = Self::compose_variance_position(position, Variance::Contravariant);
                let ret_pos = Self::compose_variance_position(position, Variance::Covariant);
                let mut out = self.protocol_annot_variance_use(ret, param_name, ret_pos);
                for param in params {
                    out = Self::merge_variance_use(
                        out,
                        self.protocol_annot_variance_use(param, param_name, param_pos),
                    );
                }
                out
            }
            TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => Variance::Inferred,
        }
    }

    pub(super) fn protocol_annot_contains_protocol_ref(&self, annot: &TypeAnnot) -> bool {
        match &annot.kind {
            TypeAnnotKind::Named(name) => self.is_protocol(name),
            TypeAnnotKind::StringExpr(text) => self
                .class_infos
                .iter()
                .any(|(name, info)| info.is_protocol && text.contains(name)),
            TypeAnnotKind::Subscript { name, args } => {
                self.is_protocol(name)
                    || args
                        .iter()
                        .any(|arg| self.protocol_annot_contains_protocol_ref(arg))
            }
            TypeAnnotKind::Union(items) | TypeAnnotKind::TypeList(items) => items
                .iter()
                .any(|item| self.protocol_annot_contains_protocol_ref(item)),
            TypeAnnotKind::Optional(inner) | TypeAnnotKind::Unpack(inner) => {
                self.protocol_annot_contains_protocol_ref(inner)
            }
            TypeAnnotKind::Callable { params, ret, .. } => {
                params
                    .iter()
                    .any(|param| self.protocol_annot_contains_protocol_ref(param))
                    || self.protocol_annot_contains_protocol_ref(ret)
            }
            TypeAnnotKind::NatLit(_)
            | TypeAnnotKind::IntLit(_)
            | TypeAnnotKind::NatBinOp { .. }
            | TypeAnnotKind::Invalid
            | TypeAnnotKind::Ellipsis
            | TypeAnnotKind::Unknown => false,
        }
    }

    pub(super) fn protocol_has_protocol_member_refs(&self, class: &ClassDef) -> bool {
        for stmt in &class.body {
            match &stmt.kind {
                StmtKind::Assign {
                    type_annot: Some(annot),
                    ..
                } => {
                    if self.protocol_annot_contains_protocol_ref(annot) {
                        return true;
                    }
                }
                StmtKind::FunDef(fun) => {
                    if fun
                        .return_type
                        .as_ref()
                        .is_some_and(|annot| self.protocol_annot_contains_protocol_ref(annot))
                    {
                        return true;
                    }
                    if fun.params.iter().any(|param| {
                        param.type_annot
                            .as_ref()
                            .is_some_and(|annot| self.protocol_annot_contains_protocol_ref(annot))
                    }) {
                        return true;
                    }
                }
                StmtKind::Decorated { inner, .. } => {
                    if let StmtKind::FunDef(fun) = &inner.kind {
                        if fun
                            .return_type
                            .as_ref()
                            .is_some_and(|annot| self.protocol_annot_contains_protocol_ref(annot))
                        {
                            return true;
                        }
                        if fun.params.iter().any(|param| {
                            param.type_annot
                                .as_ref()
                                .is_some_and(|annot| self.protocol_annot_contains_protocol_ref(annot))
                        }) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    pub(super) fn check_protocol_variance_declarations(&mut self, class: &ClassDef) {
        let Some(info) = self.class_infos.get(&class.name) else {
            return;
        };
        if !info.is_protocol {
            return;
        }
        if self.protocol_has_protocol_member_refs(class) {
            return;
        }
        let declared = self.protocol_param_declared_variances(class);
        if declared.is_empty() {
            return;
        }
        let inferred = self.protocol_inferred_variances_from_body(class);
        let param_names: Vec<String> = declared.iter().map(|(name, _)| name.clone()).collect();
        let use_spans = self.protocol_variance_use_spans(class, &param_names);
        for (idx, (((name, declared_variance), inferred_variance), (cov_spans, contra_spans))) in
            declared
                .iter()
                .zip(inferred.iter())
                .zip(use_spans.iter())
                .enumerate()
        {
            if info
                .type_params
                .get(idx)
                .is_some_and(|tp| !matches!(tp.kind, TypeVarKind::TypeVar))
            {
                continue;
            }
            match (*declared_variance, *inferred_variance) {
                (Variance::Covariant, Variance::Contravariant | Variance::Invariant) => {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' should not be covariant here", name),
                        class.span,
                    ));
                    for sp in contra_spans {
                        self.errors.push(TypeError::other(
                            format!("covariant type parameter '{}' used in input position", name),
                            *sp,
                        ));
                    }
                }
                (Variance::Contravariant, Variance::Covariant | Variance::Invariant) => {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' should not be contravariant here", name),
                        class.span,
                    ));
                    for sp in cov_spans {
                        self.errors.push(TypeError::other(
                            format!(
                                "contravariant type parameter '{}' used in output position",
                                name
                            ),
                            *sp,
                        ));
                    }
                }
                (Variance::Invariant, Variance::Covariant) => {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' should be covariant", name),
                        class.span,
                    ));
                }
                (Variance::Invariant, Variance::Contravariant) => {
                    self.errors.push(TypeError::other(
                        format!("type parameter '{}' should be contravariant", name),
                        class.span,
                    ));
                }
                _ => {}
            }
        }
    }

    pub(super) fn protocol_base_names_of(&self, class_name: &str) -> Vec<String> {
        fn visit(this: &Checker, class_name: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
            if !seen.insert(class_name.to_string()) {
                return;
            }
            let Some(class_info) = this.class_infos.get(class_name) else {
                return;
            };
            for base in &class_info.bases {
                if let Some(base_info) = this.class_infos.get(base) {
                    if base_info.is_protocol && !out.contains(base) {
                        out.push(base.clone());
                    }
                    visit(this, base, seen, out);
                }
            }
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        visit(self, class_name, &mut seen, &mut out);
        out
    }

    pub(super) fn lookup_nonprotocol_method_member<'a>(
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
                if !class_info.is_protocol {
                    return Some(member);
                }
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

    pub(super) fn lookup_nonprotocol_field_member<'a>(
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
                if !class_info.is_protocol {
                    return Some(member);
                }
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

    pub(super) fn class_has_unimplemented_protocol_obligations(&self, class_name: &str) -> bool {
        let protocol_bases = self.protocol_base_names_of(class_name);
        if protocol_bases.is_empty() {
            return false;
        }
        for proto_name in protocol_bases {
            for method_name in self.required_protocol_method_names(&proto_name) {
                if let Some(proto_member) = self.lookup_class_method_member(&proto_name, &method_name) {
                    if !proto_member.is_abstract {
                        continue;
                    }
                }
                let Some(value_member) =
                    self.lookup_nonprotocol_method_member(class_name, &method_name)
                else {
                    return true;
                };
                if value_member.is_abstract {
                    return true;
                }
            }
            let Some(proto_info) = self.class_infos.get(&proto_name) else {
                continue;
            };
            for (field_name, proto_field) in &proto_info.fields {
                if Self::protocol_member_is_skippable(field_name) {
                    continue;
                }
                if proto_field.is_classvar
                    && !proto_field.has_default
                    && self.lookup_nonprotocol_field_member(class_name, field_name).is_none()
                {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn protocol_has_plain_instance_fields(&self, proto_name: &str) -> bool {
        self.class_infos
            .get(proto_name)
            .is_some_and(|info| info.fields.values().any(|field| !field.is_classvar))
    }

    pub(super) fn check_protocol_method_bodies(&mut self, class: &ClassDef) {
        let Some(class_info) = self.class_infos.get(&class.name) else {
            return;
        };
        let enforce_protocol_self_assignments = class_info.is_protocol;
        let has_protocol_bases = !self.protocol_base_names_of(&class.name).is_empty();
        if !enforce_protocol_self_assignments && !has_protocol_bases {
            return;
        }
        let declared_fields: HashSet<String> = class_info.fields.keys().cloned().collect();
        let protocol_bases = self.protocol_base_names_of(&class.name);
        for stmt in &class.body {
            let fun = match &stmt.kind {
                StmtKind::FunDef(fun) => Some(fun),
                StmtKind::Decorated { inner, .. } => match &inner.kind {
                    StmtKind::FunDef(fun) => Some(fun),
                    _ => None,
                },
                _ => None,
            };
            let Some(fun) = fun else { continue; };
            for body_stmt in &fun.body {
                self.check_protocol_method_stmt(
                    body_stmt,
                    enforce_protocol_self_assignments.then_some(&declared_fields),
                    &protocol_bases,
                );
            }
        }
    }

    pub(super) fn check_deprecated_protocol_overrides(&mut self, class: &ClassDef) {
        let protocol_bases = self.protocol_base_names_of(&class.name);
        if protocol_bases.is_empty() {
            return;
        }
        let mut deprecated_proto_methods = HashSet::new();
        for proto_name in protocol_bases {
            if let Some(proto_info) = self.class_infos.get(&proto_name) {
                for (method_name, member) in &proto_info.methods {
                    if member.is_deprecated {
                        deprecated_proto_methods.insert(method_name.clone());
                    }
                }
            }
        }
        if deprecated_proto_methods.is_empty() {
            return;
        }
        for stmt in &class.body {
            let fun = match &stmt.kind {
                StmtKind::FunDef(fun) => Some(fun),
                StmtKind::Decorated { inner, .. } => match &inner.kind {
                    StmtKind::FunDef(fun) => Some(fun),
                    _ => None,
                },
                _ => None,
            };
            let Some(fun) = fun else { continue; };
            if deprecated_proto_methods.contains(&fun.name) {
                self.errors.push(TypeError::other(
                    format!("implementation of deprecated method '{}'", fun.name),
                    fun.span,
                ));
            }
        }
    }

    pub(super) fn check_protocol_method_stmt(
        &mut self,
        stmt: &Stmt,
        declared_fields: Option<&HashSet<String>>,
        protocol_bases: &[String],
    ) {
        match &stmt.kind {
            StmtKind::Assign { target, type_annot, .. } => {
                if let Pattern::Name(_, _) = target {
                    // local variable assignment
                }
                if let Some(annot) = type_annot {
                    let _ = annot;
                }
            }
            StmtKind::Reassign { target, .. } => {
                if let ExprKind::Member { obj, field } = &target.kind {
                    if matches!(&obj.kind, ExprKind::Ident(name) if name == "self")
                        && declared_fields.is_some_and(|fields| !fields.contains(field))
                    {
                        self.errors.push(TypeError::other(
                            "use of self variables not allowed",
                            target.span,
                        ));
                    }
                }
            }
            StmtKind::Expr(expr) => {
                self.check_protocol_super_call_expr(expr, protocol_bases);
            }
            StmtKind::Return(Some(expr)) => {
                self.check_protocol_super_call_expr(expr, protocol_bases);
            }
            StmtKind::If { branches, else_body } => {
                for (_, body) in branches {
                    for stmt in body {
                        self.check_protocol_method_stmt(stmt, declared_fields, protocol_bases);
                    }
                }
                if let Some(body) = else_body {
                    for stmt in body {
                        self.check_protocol_method_stmt(stmt, declared_fields, protocol_bases);
                    }
                }
            }
            StmtKind::For { body, .. }
            | StmtKind::While { body, .. }
            | StmtKind::With { body, .. } => {
                for stmt in body {
                    self.check_protocol_method_stmt(stmt, declared_fields, protocol_bases);
                }
            }
            _ => {}
        }
    }

    pub(super) fn check_protocol_super_call_expr(&mut self, expr: &Expr, protocol_bases: &[String]) {
        match &expr.kind {
            ExprKind::Call { func, args, kwargs } => {
                if let ExprKind::Member { obj, field } = &func.kind {
                    if let ExprKind::Call { func: super_func, args: super_args, kwargs: super_kwargs } = &obj.kind {
                        if matches!(&super_func.kind, ExprKind::Ident(name) if name == "super")
                            && super_args.is_empty()
                            && super_kwargs.is_empty()
                        {
                            for proto_name in protocol_bases {
                                if let Some(proto_info) = self.class_infos.get(proto_name)
                                    && let Some(member) = proto_info.methods.get(field)
                                    && member.is_abstract
                                {
                                    self.errors.push(TypeError::other(
                                        "no default implementation",
                                        expr.span,
                                    ));
                                    break;
                                }
                            }
                        }
                    }
                }
                self.check_protocol_super_call_expr(func, protocol_bases);
                for arg in args {
                    self.check_protocol_super_call_expr(arg, protocol_bases);
                }
                for (_, arg) in kwargs {
                    self.check_protocol_super_call_expr(arg, protocol_bases);
                }
            }
            ExprKind::Member { obj, .. } | ExprKind::UnaryOp { operand: obj, .. } => {
                self.check_protocol_super_call_expr(obj, protocol_bases);
            }
            ExprKind::BinOp { left, right, .. } => {
                self.check_protocol_super_call_expr(left, protocol_bases);
                self.check_protocol_super_call_expr(right, protocol_bases);
            }
            _ => {}
        }
    }

    pub(super) fn function_ident_satisfies_protocol(
        &self,
        function_name: &str,
        proto_name: &str,
    ) -> bool {
        if !self.function_meta.contains_key(function_name) && !self.overloads.contains_key(function_name)
        {
            return false;
        }
        let Some(proto_info) = self.class_infos.get(proto_name) else {
            return false;
        };

        let source_variants = self.function_ident_callable_variants(function_name);
        let target_variants = self.protocol_callable_variants(proto_name);
        let callable_ok = !target_variants.is_empty()
            && self.callable_variants_subtype(&source_variants, &target_variants);
        let typedict_unpack_ok =
            self.function_ident_satisfies_protocol_via_typedict_unpack(function_name, proto_name);
        if !callable_ok && !typedict_unpack_ok {
            return false;
        }

        let qualified = format!("{}.__call__", proto_name);
        let call_unpack_td = self.method_kwargs_unpack_typedicts.get(&qualified);
        if call_unpack_td.is_some() && !typedict_unpack_ok {
            return false;
        }

        for (method_name, member) in &proto_info.methods {
            if method_name == "__call__" || method_name.starts_with('_') {
                continue;
            }
            if !matches!(self.function_object_builtin_field_type(method_name), Some(_))
                || member.is_property
            {
                return false;
            }
        }
        for (field_name, member) in &proto_info.fields {
            if field_name.starts_with('_') {
                continue;
            }
            let Some(provided) = self.function_object_builtin_field_type(field_name) else {
                return false;
            };
            let required = self.specialized_protocol_member_requirement_type(
                &Type::Record {
                    name: proto_name.to_string(),
                    fields: vec![],
                },
                member,
            );
            if !self.protocol_field_types_compatible(&provided, &required, false) {
                return false;
            }
        }

        true
    }

    pub(super) fn function_ident_satisfies_protocol_via_typedict_unpack(
        &self,
        function_name: &str,
        proto_name: &str,
    ) -> bool {
        let qualified = format!("{}.__call__", proto_name);
        let Some(call_meta) = self.method_meta.get(&qualified) else {
            return false;
        };
        let Some(call_member) = self
            .class_infos
            .get(proto_name)
            .and_then(|info| info.methods.get("__call__"))
        else {
            return false;
        };
        let call_unpack_td = self.method_kwargs_unpack_typedicts.get(&qualified);
        let fun_unpack_td = self.kwargs_unpack_typedicts.get(function_name);

        if let Some(target_td) = call_unpack_td {
            let Some(source_td) = fun_unpack_td else {
                return false;
            };
            return self.typeddict_types_compatible(target_td, source_td);
        }

        if call_meta
            .params
            .iter()
            .skip(1)
            .any(|param| !matches!(param.kind, uir::ParamKind::KeywordOnly))
        {
            return false;
        }

        let Some(source_td) = fun_unpack_td else {
            return false;
        };
        let Some(source_fields) = self.collect_typeddict_fields(source_td) else {
            return false;
        };
        let mut required_source_keys: HashSet<String> = source_fields
            .iter()
            .filter_map(|(name, field)| field.is_required.then_some(name.clone()))
            .collect();
        let Type::Fun {
            params: call_param_types,
            ..
        } = self.subst.resolve_type(&call_member.ty)
        else {
            return false;
        };
        let target_params = &call_meta.params[1..];
        if call_param_types.len() < target_params.len() + 1 {
            return false;
        }
        for (param_meta, target_ty) in target_params.iter().zip(call_param_types.iter().skip(1)) {
            let Some(param_name) = param_meta.name.as_ref() else {
                return false;
            };
            let Some(field) = source_fields.get(param_name) else {
                return false;
            };
            if !assignable::is_assignable(target_ty, &field.ty, &self.subst, &self.hierarchy) {
                return false;
            }
            if param_meta.has_default && field.is_required {
                return false;
            }
            required_source_keys.remove(param_name);
        }

        required_source_keys.is_empty()
    }

    pub(super) fn function_ident_callable_variants(
        &self,
        function_name: &str,
    ) -> Vec<CallableSignature> {
        if let (Some(overloads), Some(metas)) = (
            self.overloads.get(function_name),
            self.overload_meta.get(function_name),
        ) {
            let mut variants = Vec::new();
            for (sig, meta) in overloads.iter().zip(metas.iter()) {
                if let Some(variant) = self.callable_signature_from_fun(sig, meta, false) {
                    variants.push(variant);
                }
            }
            if !variants.is_empty() {
                return variants;
            }
        }
        if let Some(binding) = self.env.lookup(function_name)
            && let Some(sig) = self.callable_signature_from_binding(binding)
        {
            return vec![sig];
        }
        let (Some(binding), Some(meta)) = (
            self.env.lookup(function_name),
            self.function_meta.get(function_name),
        ) else {
            return Vec::new();
        };
        self.callable_signature_from_fun(&binding.ty, meta, false)
            .into_iter()
            .collect()
    }

    pub(super) fn function_object_builtin_field_type(&self, field_name: &str) -> Option<Type> {
        match field_name {
            "__name__" | "__module__" | "__qualname__" => Some(Type::Str),
            "__annotations__" => Some(Type::Dict(Box::new(Type::Str), Box::new(Type::Any))),
            _ => None,
        }
    }

    pub(super) fn protocol_callable_variants(&self, proto_name: &str) -> Vec<CallableSignature> {
        let qualified = format!("{}.__call__", proto_name);
        if let (Some(overloads), Some(metas)) = (
            self.overloads.get(&qualified),
            self.overload_meta.get(&qualified),
        ) {
            let mut variants = Vec::new();
            for (sig, meta) in overloads.iter().zip(metas.iter()) {
                if let Some(variant) = self.callable_signature_from_fun(sig, meta, true) {
                    variants.push(variant);
                }
            }
            if !variants.is_empty() {
                return variants;
            }
        }
        let Some(call_meta) = self.method_meta.get(&qualified) else {
            return Vec::new();
        };
        let Some(call_member) = self
            .class_infos
            .get(proto_name)
            .and_then(|info| info.methods.get("__call__"))
        else {
            return Vec::new();
        };
        self.callable_signature_from_fun(&call_member.ty, call_meta, true)
            .into_iter()
            .collect()
    }

    pub(super) fn protocol_record_callable_mismatch(
        &self,
        value_ty: &Type,
        target_ty: &Type,
    ) -> bool {
        let Type::Record {
            name: target_proto, ..
        } = self.subst.resolve_type(target_ty)
        else {
            return false;
        };
        let Type::Record {
            name: source_proto, ..
        } = self.subst.resolve_type(value_ty)
        else {
            return false;
        };
        if !self.is_protocol(&target_proto) || !self.is_protocol(&source_proto) {
            return false;
        }
        let touches_callable = !self.protocol_callable_variants(&target_proto).is_empty()
            || !self.protocol_callable_variants(&source_proto).is_empty();
        if !touches_callable {
            return false;
        }
        let target_variants = self.protocol_callable_variants(&target_proto);
        if !target_variants.is_empty()
            && target_variants
                .iter()
                .all(|variant| self.callable_signature_has_gradual_tail(variant))
        {
            return false;
        }
        let source_variants = self.protocol_callable_variants(&source_proto);
        !self.callable_variants_subtype(&source_variants, &target_variants)
    }

    pub(super) fn protocol_definition_satisfies_protocol(
        &self,
        source_ty: &Type,
        source_proto: &str,
        target_ty: &Type,
    ) -> bool {
        let Type::Record { name: target_proto, .. } = self.subst.resolve_type(target_ty) else {
            return false;
        };
        if source_proto == target_proto {
            return true;
        }
        let Some(source_info) = self.class_infos.get(source_proto) else {
            return false;
        };
        let Some(target_info) = self.class_infos.get(&target_proto) else {
            return false;
        };
        if !source_info.is_protocol || !target_info.is_protocol {
            return false;
        }

        let target_variants = self.protocol_callable_variants(&target_proto);
        let source_variants = self.protocol_callable_variants(source_proto);
        let callable_variants_ok = if !target_variants.is_empty() || !source_variants.is_empty() {
            if !target_variants.is_empty()
                && target_variants
                    .iter()
                    .all(|variant| self.callable_signature_has_gradual_tail(variant))
            {
                true
            } else {
                self.callable_variants_subtype(&source_variants, &target_variants)
            }
        } else {
            true
        };
        if !callable_variants_ok {
            return false;
        }
        let source_type_arg_map = self
            .record_type_args(source_ty)
            .filter(|(source_name, _)| source_name == source_proto)
            .and_then(|(_, source_args)| {
                let source_info = self.class_infos.get(source_proto)?;
                (!source_info.type_params.is_empty())
                    .then(|| self.specialization_type_arg_map(source_info, &source_args))
            });

        for method_name in self.required_protocol_method_names(&target_proto) {
            if method_name == "__call__" && !target_variants.is_empty() && !source_variants.is_empty() {
                continue;
            }
            let Some(required) =
                self.protocol_method_requirement_type(target_ty, &target_proto, &method_name)
            else {
                return false;
            };
            let target_member = self.lookup_class_method_member(&target_proto, &method_name);
            if target_member.is_some_and(|member| member.is_property) {
                let Some(target_member) = target_member else {
                    return false;
                };
                let target_requires_mutable = target_member.has_setter;
                if let Some(source_member) = self.lookup_class_method_member(source_proto, &method_name) {
                    if !source_member.is_property {
                        return false;
                    }
                    if target_requires_mutable && !source_member.has_setter {
                        return false;
                    }
                    let provided = self.protocol_instance_member_requirement_type(source_member);
                    if target_requires_mutable
                        && !self.protocol_mutable_field_annotation_compatible(source_member, target_member)
                    {
                        return false;
                    }
                    if !self.protocol_field_types_compatible(&provided, &required, target_requires_mutable) {
                        return false;
                    }
                } else if let Some(source_field) =
                    self.lookup_class_field_member(source_proto, &method_name)
                {
                    if source_field.is_classvar {
                        return false;
                    }
                    if target_requires_mutable
                        && !self.protocol_mutable_field_annotation_compatible(source_field, target_member)
                    {
                        return false;
                    }
                    if !self.protocol_field_types_compatible(&source_field.ty, &required, target_requires_mutable) {
                        return false;
                    }
                } else {
                    return false;
                }
            } else {
                let source_member = self.lookup_class_method_member(source_proto, &method_name);
                let provided = if let Some(source_member) = source_member {
                    let provided = self.protocol_instance_member_requirement_type(source_member);
                    if let Some(source_type_arg_map) = source_type_arg_map.as_ref() {
                        self.substitute_type_params(&provided, source_type_arg_map)
                    } else {
                        provided
                    }
                } else if let Some(provided) =
                    self.protocol_method_requirement_type(source_ty, source_proto, &method_name)
                {
                    provided
                } else {
                    return false;
                };
                if let Some(target_member) = target_member {
                    if !target_member.is_deprecated
                        && source_member.is_some_and(|source_member| source_member.is_deprecated)
                    {
                        return false;
                    }
                }
                if !self.protocol_member_types_compatible(&provided, &required) {
                    return false;
                }
            }
        }

        for (field_name, target_field) in &target_info.fields {
            if field_name.starts_with('_') {
                continue;
            }
            let Some(source_field) = self.lookup_class_field_member(source_proto, field_name) else {
                return false;
            };
            if self.effective_member_is_classvar(target_field)
                != self.effective_member_is_classvar(source_field)
            {
                return false;
            }
            let required = self.specialized_protocol_member_requirement_type(target_ty, target_field);
            if !self.protocol_mutable_field_annotation_compatible(source_field, target_field) {
                return false;
            }
            let provided = if let Some(source_type_arg_map) = source_type_arg_map.as_ref() {
                self.substitute_type_params(&source_field.ty, source_type_arg_map)
            } else {
                source_field.ty.clone()
            };
            if !self.protocol_field_types_compatible(&provided, &required, true) {
                return false;
            }
        }

        true
    }

    pub(super) fn function_ident_protocol_mismatch(
        &self,
        value: &Expr,
        target_ty: &Type,
    ) -> bool {
        let ExprKind::Ident(function_name) = &value.kind else {
            return false;
        };
        if !self.function_meta.contains_key(function_name) && !self.overloads.contains_key(function_name)
        {
            return false;
        }
        match self.subst.resolve_type(target_ty) {
            Type::Record { name, .. } if self.is_protocol(&name) => {
                !self.function_ident_satisfies_protocol(function_name, &name)
            }
            Type::TypeType(inner) => match inner.as_ref() {
                Type::Record { name, .. } if self.is_protocol(name) => {
                    !self.function_ident_satisfies_protocol(function_name, name)
                }
                _ => false,
            },
            Type::Record { name, .. } => self.class_infos.contains_key(&name),
            _ => false,
        }
    }
}
