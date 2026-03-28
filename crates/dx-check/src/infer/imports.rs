use super::*;

impl Checker {
    fn ensure_known_typing_protocol(&mut self, name: &str) {
        if self.class_infos.contains_key(name) && self.type_defs.contains_key(name) {
            return;
        }

        let protocol_methods: Vec<(String, Type)> = match name {
            "Hashable" => vec![(
                "__hash__".to_string(),
                Type::Fun {
                    params: vec![Type::Unknown],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Int),
                },
            )],
            "Sized" => vec![(
                "__len__".to_string(),
                Type::Fun {
                    params: vec![Type::Unknown],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Int),
                },
            )],
            "Iterable" => vec![(
                "__iter__".to_string(),
                Type::Fun {
                    params: vec![Type::Unknown],
                    effect: EffectRow::Empty,
                    ret: Box::new(Type::Unknown),
                },
            )],
            "Iterator" => vec![
                (
                    "__iter__".to_string(),
                    Type::Fun {
                        params: vec![Type::Unknown],
                        effect: EffectRow::Empty,
                        ret: Box::new(Type::Unknown),
                    },
                ),
                (
                    "__next__".to_string(),
                    Type::Fun {
                        params: vec![Type::Unknown],
                        effect: EffectRow::Empty,
                        ret: Box::new(Type::Unknown),
                    },
                ),
            ],
            _ => return,
        };

        self.type_defs.entry(name.to_string()).or_insert_with(|| crate::env::TypeDef {
            name: name.to_string(),
            type_params: vec![],
            fields: vec![],
            base_type: None,
        });

        let mut methods = HashMap::new();
        let mut method_names = Vec::new();
        for (method_name, ty) in protocol_methods {
            method_names.push(method_name.clone());
            methods.insert(
                method_name,
                MemberInfo {
                    ty,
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
                    has_default: true,
                    include_in_init: false,
                    init_alias: None,
                    defined_in: name.to_string(),
                },
            );
        }

        self.class_methods
            .entry(name.to_string())
            .or_insert_with(|| method_names);
        self.class_infos.entry(name.to_string()).or_insert_with(|| ClassInfo {
            name: name.to_string(),
            type_params: vec![],
            bases: vec!["Protocol".to_string()],
            base_types: vec![],
            metaclass_name: None,
            fields: HashMap::new(),
            field_order: vec![],
            methods,
            mro: vec![name.to_string()],
            is_protocol: true,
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
            is_namedtuple: false,
        });
        self.hierarchy.add(name, &["Protocol".to_string()]);
    }

    pub(super) fn resolve_import(&mut self, import: &uir::Import) {
        match &import.kind {
            uir::ImportKind::From { path, names } => {
                let module = path.join(".");
                match module.as_str() {
                    "typing" | "typing_extensions" | "collections.abc" | "abc"
                    | "collections" | "contextlib" | "functools" | "types" => {
                        for (name, alias) in names {
                            let bind_name = alias.as_ref().unwrap_or(name).clone();
                            let ty = self.typing_symbol_type(name);
                            self.env.bind(bind_name.clone(), ty, false);
                            self.bind_annotation_runtime_name(bind_name.clone(), true);
                            if name == "TypeAlias" {
                                self.type_alias_names.insert(bind_name.clone());
                            } else if name == "ClassVar" {
                                self.classvar_names.insert(bind_name.clone());
                            }
                            if matches!(
                                name.as_str(),
                                "Annotated"
                                    | "Callable"
                                    | "ClassVar"
                                    | "Final"
                                    | "Literal"
                                    | "NotRequired"
                                    | "ReadOnly"
                                    | "Required"
                                    | "TypeGuard"
                                    | "TypeIs"
                                    | "TypeAlias"
                                    | "Unpack"
                            ) {
                                self.typing_special_form_aliases
                                    .insert(bind_name, name.clone());
                            }
                        }
                    }
                    "dataclasses" => {
                        for (name, alias) in names {
                            let bind_name = alias.as_ref().unwrap_or(name).clone();
                            self.env.bind(bind_name, Type::Unknown, false);
                            self.bind_annotation_runtime_name(alias.as_ref().unwrap_or(name).clone(), true);
                        }
                    }
                    "enum" => {
                        for (name, alias) in names {
                            let bind_name = alias.as_ref().unwrap_or(name).clone();
                            self.env.bind(bind_name, Type::Unknown, false);
                            self.bind_annotation_runtime_name(alias.as_ref().unwrap_or(name).clone(), true);
                        }
                    }
                    _ => {
                        if let Some(exports) = self.load_local_module_exports(path) {
                            for (name, alias) in names {
                                let bind_name = alias.as_ref().unwrap_or(name).clone();
                                let export = exports.get(name).cloned().unwrap_or(LocalModuleExport {
                                    ty: Type::Unknown,
                                    is_final: false,
                                    is_deprecated: false,
                                    overloads: vec![],
                                    overload_meta: vec![],
                                });
                                if export.is_deprecated {
                                    self.deprecated_names.insert(bind_name.clone());
                                    self.errors.push(TypeError::other(
                                        format!("use of deprecated import '{}'", name),
                                        import.span,
                                    ));
                                }
                                if export.is_final {
                                    self.env.bind_final(bind_name.clone(), export.ty);
                                } else {
                                    self.env.bind(bind_name.clone(), export.ty, false);
                                }
                                self.bind_annotation_runtime_name(bind_name, true);
                            }
                        } else {
                            for (name, alias) in names {
                                let bind_name = alias.as_ref().unwrap_or(name).clone();
                                if self.env.lookup(&bind_name).is_none() {
                                    self.env.bind(bind_name, Type::Unknown, false);
                                }
                                self.bind_annotation_runtime_name(alias.as_ref().unwrap_or(name).clone(), true);
                            }
                        }
                    }
                }
            }
            uir::ImportKind::Module { path, alias } => {
                let module = path.join(".");
                let bind_name = alias.as_ref().unwrap_or(&path[0]).clone();
                let ty = self
                    .load_local_module_type(path)
                    .unwrap_or(Type::Unknown);
                self.env.bind(bind_name.clone(), ty, false);
                self.bind_annotation_runtime_name(bind_name.clone(), false);
                self.module_alias_paths.insert(bind_name, path.clone());
                let _ = module;
            }
            uir::ImportKind::Star { path } => {
                if let Some(exports) = self.load_local_module_exports(path) {
                    for (name, export) in exports {
                        if export.is_final {
                            self.env.bind_final(name.clone(), export.ty);
                        } else {
                            self.env.bind(name.clone(), export.ty, false);
                        }
                        self.bind_annotation_runtime_name(name, true);
                    }
                } else {
                    let _ = path;
                }
            }
        }
    }

    pub(super) fn load_local_module_type(&mut self, path: &[String]) -> Option<Type> {
        let exports = self.load_local_module_exports(path)?;
        Some(Type::Record {
            name: path.last().cloned().unwrap_or_else(|| "__module__".to_string()),
            fields: exports
                .into_iter()
                .map(|(name, export)| (name, export.ty))
                .collect(),
        })
    }

    pub(super) fn load_local_module_exports(&mut self, path: &[String]) -> Option<HashMap<String, LocalModuleExport>> {
        let current_path = self.current_module_path.as_ref()?;
        let base_dir = current_path.parent()?;
        let py_file = base_dir.join(format!("{}.py", path.join("/")));
        if py_file.exists() {
            return self.parse_local_module_exports(&py_file);
        }
        let package_init_py = base_dir.join(path.join("/")).join("__init__.py");
        if package_init_py.exists() {
            return self.parse_local_module_exports(&package_init_py);
        }
        let pyi_file = base_dir.join(format!("{}.pyi", path.join("/")));
        if pyi_file.exists() {
            return self.parse_local_stub_exports(&pyi_file);
        }
        let package_init_pyi = base_dir.join(path.join("/")).join("__init__.pyi");
        if package_init_pyi.exists() {
            return self.parse_local_stub_exports(&package_init_pyi);
        }
        None
    }

    pub(super) fn parse_local_module_exports(&mut self, module_file: &Path) -> Option<HashMap<String, LocalModuleExport>> {
        let src = std::fs::read_to_string(module_file).ok()?;
        let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
        let module = dx_parser::Parser::new(tokens).parse_module();
        let decls = crate::declare::collect_declarations(&module);
        let mut exports = HashMap::new();
        let mut deprecated_classes = HashSet::new();

        for stmt in &module.stmts {
            if let StmtKind::Decorated { decorators, inner } = &stmt.kind {
                if Self::decorators_contain_deprecated(decorators)
                    && let StmtKind::ClassDef(class) = &inner.kind
                {
                    deprecated_classes.insert(class.name.clone());
                }
            }
        }

        for (child, parents) in &decls.hierarchy {
            self.hierarchy.add(child, parents);
        }
        for (name, methods) in &decls.class_methods {
            self.class_methods.entry(name.clone()).or_insert_with(|| methods.clone());
        }
        for (name, finals) in &decls.final_methods {
            self.final_methods.entry(name.clone()).or_insert_with(|| finals.clone());
        }
        for (name, info) in &decls.classes {
            self.class_infos.entry(name.clone()).or_insert_with(|| info.clone());
            exports.insert(
                name.clone(),
                LocalModuleExport {
                    ty: Type::Record {
                        name: name.clone(),
                        fields: vec![],
                    },
                    is_final: false,
                    is_deprecated: deprecated_classes.contains(name),
                    overloads: vec![],
                    overload_meta: vec![],
                },
            );
        }

        for (name, ty) in &decls.functions {
            let meta = decls.function_meta.get(name);
            exports.insert(
                name.clone(),
                LocalModuleExport {
                    ty: ty.clone(),
                    is_final: false,
                    is_deprecated: meta.is_some_and(|m| m.is_deprecated),
                    overloads: decls.overloads.get(name).cloned().unwrap_or_default(),
                    overload_meta: decls.overload_meta.get(name).cloned().unwrap_or_default(),
                },
            );
        }

        for stmt in &module.stmts {
            if let StmtKind::Assign { target, value, type_annot, .. } = &stmt.kind
                && let Pattern::Name(name, _) = target
            {
                if exports.contains_key(name) {
                    continue;
                }
                let is_final = type_annot.as_ref().is_some_and(Self::annot_contains_final);
                let field_ty = type_annot
                    .as_ref()
                    .and_then(|annot| self.resolve_type_annot(annot).ok())
                    .or_else(|| self.module_literal_type(value))
                    .unwrap_or(Type::Unknown);
                exports.insert(
                    name.clone(),
                    LocalModuleExport {
                        ty: field_ty,
                        is_final,
                        is_deprecated: false,
                        overloads: vec![],
                        overload_meta: vec![],
                    },
                );
            }
        }

        Some(exports)
    }

    pub(super) fn parse_local_stub_exports(&mut self, module_file: &Path) -> Option<HashMap<String, LocalModuleExport>> {
        let src = std::fs::read_to_string(module_file).ok()?;
        let mut exports = HashMap::new();
        let lines: Vec<&str> = src.lines().collect();
        let mut i = 0;
        let mut next_class_final = false;

        while i < lines.len() {
            let line = lines[i];
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("\"\"\"") {
                i += 1;
                continue;
            }
            if trimmed == "@overload" {
                i += 1;
                continue;
            }
            if !line.starts_with(' ') && !line.starts_with('\t') && trimmed.starts_with("def ") {
                if let Some((fun_name, fun_ty)) = self.parse_stub_function_signature(trimmed) {
                    exports.insert(
                        fun_name,
                        LocalModuleExport {
                            ty: fun_ty,
                            is_final: false,
                            is_deprecated: false,
                            overloads: vec![],
                            overload_meta: vec![],
                        },
                    );
                }
                i += 1;
                continue;
            }
            if !line.starts_with(' ') && !line.starts_with('\t') && trimmed.contains(':') && !trimmed.starts_with("class ") {
                if let Some((name, ty)) = self.parse_stub_const_signature(trimmed) {
                    exports.insert(
                        name,
                        LocalModuleExport {
                            ty,
                            is_final: false,
                            is_deprecated: false,
                            overloads: vec![],
                            overload_meta: vec![],
                        },
                    );
                }
                i += 1;
                continue;
            }
            if trimmed == "@final" {
                next_class_final = true;
                i += 1;
                continue;
            }
            if trimmed.starts_with("class ") && trimmed.ends_with(':') {
                let class_sig = trimmed.strip_prefix("class ").unwrap().strip_suffix(':').unwrap().trim();
                let (class_name, bases) = if let Some((name, rest)) = class_sig.split_once('(') {
                    let base_str = rest.strip_suffix(')').unwrap_or(rest);
                    let parsed_bases: Vec<String> = base_str
                        .split(',')
                        .map(|b| b.trim())
                        .filter(|b| !b.is_empty())
                        .map(|b| b.to_string())
                        .collect();
                    (name.trim().to_string(), parsed_bases)
                } else {
                    (class_sig.to_string(), vec!["object".to_string()])
                };

                self.hierarchy.add(&class_name, &bases);
                if next_class_final {
                    self.final_classes.insert(class_name.clone());
                }
                next_class_final = false;

                let is_enum = bases.iter().any(|b| matches!(b.as_str(), "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag"));
                let mut methods = HashMap::new();
                let mut fields = HashMap::new();
                let mut field_order = Vec::new();
                let mut method_names = Vec::new();
                i += 1;
                let mut pending_final = false;
                let mut pending_property = false;
                let mut pending_static = false;
                let mut pending_classmethod = false;
                while i < lines.len() {
                    let member_line = lines[i];
                    if !member_line.starts_with(' ') && !member_line.starts_with('\t') && !member_line.trim().is_empty() {
                        break;
                    }
                    let member_trimmed = member_line.trim();
                    if member_trimmed.is_empty() || member_trimmed.starts_with('#') {
                        i += 1;
                        continue;
                    }
                    if member_trimmed == "@final" {
                        pending_final = true;
                        i += 1;
                        continue;
                    }
                    if member_trimmed == "@property" {
                        pending_property = true;
                        i += 1;
                        continue;
                    }
                    if member_trimmed == "@staticmethod" {
                        pending_static = true;
                        i += 1;
                        continue;
                    }
                    if member_trimmed == "@classmethod" {
                        pending_classmethod = true;
                        i += 1;
                        continue;
                    }
                    if member_trimmed == "@overload" {
                        i += 1;
                        continue;
                    }
                    if member_trimmed.starts_with("def ") {
                        if let Some((method_name, method_ty)) = self.parse_stub_function_signature(member_trimmed) {
                            method_names.push(method_name.clone());
                            methods.insert(
                                method_name.clone(),
                                MemberInfo {
                                    ty: method_ty,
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
                                    is_final: pending_final,
                                    is_property: pending_property,
                                    has_setter: false,
                                    is_static: pending_static,
                                    is_classmethod: pending_classmethod,
                                    is_abstract: false,
                                    has_default: false,
                                    include_in_init: false,
                                    init_alias: None,
                                    defined_in: class_name.clone(),
                                },
                            );
                            if pending_final {
                                self.final_methods
                                    .entry(class_name.clone())
                                    .or_default()
                                    .push(method_name);
                            }
                            pending_final = false;
                            pending_property = false;
                            pending_static = false;
                            pending_classmethod = false;
                        }
                    } else if let Some((field_name, field_ty)) = self.parse_stub_const_signature(member_trimmed) {
                        let is_classvar = member_trimmed.contains("ClassVar[");
                        if !field_order.contains(&field_name) {
                            field_order.push(field_name.clone());
                        }
                        fields.insert(
                            field_name.clone(),
                            MemberInfo {
                                ty: field_ty.clone(),
                                assignment_ty: None,
                                declared_type_name: None,
                                contains_self_type: false,
                                contains_self_return_type: false,
                                is_deprecated: false,
                                setter_is_deprecated: false,
                                is_classvar,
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
                                has_default: true,
                                include_in_init: false,
                                init_alias: None,
                                defined_in: class_name.clone(),
                            },
                        );
                        if is_enum && field_name == "_value_" {
                            if !field_order.contains(&"value".to_string()) {
                                field_order.push("value".to_string());
                            }
                            fields.insert(
                                "value".to_string(),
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
                                    is_property: true,
                                    has_setter: false,
                                    is_static: false,
                                    is_classmethod: false,
                                    is_abstract: false,
                                    has_default: true,
                                    include_in_init: false,
                                    init_alias: None,
                                    defined_in: class_name.clone(),
                                },
                            );
                        }
                        pending_final = false;
                        pending_property = false;
                        pending_static = false;
                        pending_classmethod = false;
                    } else if is_enum && member_trimmed.contains('=') {
                        let member_name = member_trimmed.split('=').next().unwrap_or("").trim();
                        if !member_name.is_empty()
                            && member_name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        {
                            let member_ty = Type::Record {
                                name: class_name.clone(),
                                fields: vec![],
                            };
                            if !field_order.contains(&member_name.to_string()) {
                                field_order.push(member_name.to_string());
                            }
                            fields.insert(
                                member_name.to_string(),
                                MemberInfo {
                                    ty: member_ty,
                                    assignment_ty: None,
                                    declared_type_name: None,
                                    contains_self_type: false,
                                    contains_self_return_type: false,
                                    is_deprecated: false,
                                    setter_is_deprecated: false,
                                    is_classvar: true,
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
                                    has_default: true,
                                    include_in_init: false,
                                    init_alias: None,
                                    defined_in: class_name.clone(),
                                },
                            );
                        }
                        pending_final = false;
                    } else {
                        pending_final = false;
                        pending_property = false;
                        pending_static = false;
                        pending_classmethod = false;
                    }
                    i += 1;
                }

                self.class_methods.insert(class_name.clone(), method_names);
                self.class_infos.insert(
                    class_name.clone(),
                    ClassInfo {
                        name: class_name.clone(),
                        type_params: vec![],
                        bases: bases.clone(),
                        base_types: vec![],
                        metaclass_name: None,
                        fields,
                        field_order,
                        methods,
                        mro: vec![],
                        is_protocol: false,
                        is_runtime_checkable: false,
                        is_abstract: false,
                        is_final: self.final_classes.contains(&class_name),
                        is_typeddict: false,
                        typeddict_total: true,
                        typeddict_closed: None,
                        typeddict_extra_items: None,
                        typeddict_extra_items_readonly: false,
                        is_enum,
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
                        is_namedtuple: false,
                    },
                );
                exports.insert(
                    class_name.clone(),
                    LocalModuleExport {
                        ty: Type::Record {
                            name: class_name,
                            fields: vec![],
                        },
                        is_final: false,
                        is_deprecated: false,
                        overloads: vec![],
                        overload_meta: vec![],
                    },
                );
                continue;
            }
            next_class_final = false;
            i += 1;
        }

        Some(exports)
    }

    pub(super) fn parse_stub_function_signature(&self, line: &str) -> Option<(String, Type)> {
        let rest = line.strip_prefix("def ")?;
        let (name, after_name) = rest.split_once('(')?;
        let (params_str, tail) = after_name.split_once(')')?;
        let ret = tail
            .split_once("->")
            .and_then(|(_, ret_part)| ret_part.split_once(':').map(|(ret_ty, _)| ret_ty.trim()))
            .map(|ret_ty| self.parse_stub_type_str(ret_ty))
            .unwrap_or(Type::Unknown);
        let params = params_str
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != "self" && *p != "cls" && !p.starts_with('*'))
            .map(|param| {
                param
                    .split_once(':')
                    .map(|(_, ty)| self.parse_stub_type_str(ty.trim()))
                    .unwrap_or(Type::Unknown)
            })
            .collect();
        Some((
            name.trim().to_string(),
            Type::Fun {
                params,
                effect: EffectRow::Empty,
                ret: Box::new(ret),
            },
        ))
    }

    pub(super) fn parse_stub_const_signature(&self, line: &str) -> Option<(String, Type)> {
        let (name, rest) = line.split_once(':')?;
        let name = name.trim();
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let ty_str = rest.split('=').next().unwrap_or(rest).trim();
        Some((name.to_string(), self.parse_stub_type_str(ty_str)))
    }

    pub(super) fn parse_stub_type_str(&self, ty: &str) -> Type {
        match ty.trim() {
            "int" => Type::Int,
            "float" => Type::Float,
            "complex" => Type::Complex,
            "bool" => Type::Bool,
            "str" => Type::Str,
            "bytes" => Type::Bytes,
            "None" | "NoneType" => Type::None,
            "Any" => Type::Any,
            other if other.starts_with("list[") && other.ends_with(']') => {
                let inner = &other[5..other.len() - 1];
                Type::List(Box::new(self.parse_stub_type_str(inner)))
            }
            other if other.starts_with("set[") && other.ends_with(']') => {
                let inner = &other[4..other.len() - 1];
                Type::Set(Box::new(self.parse_stub_type_str(inner)))
            }
            other if other.starts_with("Sequence[") && other.ends_with(']') => {
                let inner = &other[9..other.len() - 1];
                Type::List(Box::new(self.parse_stub_type_str(inner)))
            }
            other if other.starts_with("ClassVar[") && other.ends_with(']') => {
                let inner = &other[9..other.len() - 1];
                self.parse_stub_type_str(inner)
            }
            _ => Type::Unknown,
        }
    }

    pub(super) fn module_function_type(&mut self, fun: &FunDef) -> Type {
        let params = fun
            .params
            .iter()
            .map(|param| {
                param.type_annot
                    .as_ref()
                    .and_then(|annot| self.resolve_type_annot(annot).ok())
                    .unwrap_or(Type::Unknown)
            })
            .collect();
        let ret = fun
            .return_type
            .as_ref()
            .and_then(|annot| self.resolve_type_annot(annot).ok())
            .unwrap_or(Type::Unknown);
        Type::Fun {
            params,
            effect: EffectRow::Empty,
            ret: Box::new(ret),
        }
    }

    pub(super) fn typing_symbol_type(&mut self, name: &str) -> Type {
        match name {
            "Hashable" | "Sized" | "Iterable" | "Iterator" => {
                self.ensure_known_typing_protocol(name);
                Type::Record {
                    name: name.to_string(),
                    fields: vec![],
                }
            }
            "assert_type" => Type::Fun {
                params: vec![Type::Unknown, Type::Unknown],
                effect: EffectRow::Empty,
                ret: Box::new(Type::None),
            },
            "reveal_type" => {
                let a = Type::Var(self.fresh.fresh_type_var());
                Type::Fun {
                    params: vec![a.clone()],
                    effect: EffectRow::Empty,
                    ret: Box::new(a),
                }
            }
            "cast" => Type::Fun {
                params: vec![Type::Unknown, Type::Unknown],
                effect: EffectRow::Empty,
                ret: Box::new(Type::Unknown),
            },
            "no_type_check" => Type::Unknown,
            "TYPE_CHECKING" => Type::Bool,
            _ => Type::Unknown,
        }
    }
}
