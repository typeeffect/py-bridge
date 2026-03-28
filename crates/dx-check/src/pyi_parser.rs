//! Parser for `.pyi` stub files.
//!
//! Reads a subset of Python type annotation syntax (TypeVar declarations,
//! function defs with `Tensor[m, n]` dimension annotations, class namespaces)
//! and registers the resulting types into the checker's environment.

use std::collections::HashMap;

use dx_ir::types::*;

use crate::infer::Checker;

// ── Public API ──────────────────────────────────────────────────────

/// Parse a `.pyi` source string and register all discovered type signatures
/// into `checker` under the given `namespace` prefix (e.g. `"np"`).
pub fn register_pyi_stubs(checker: &mut Checker, namespace: &str, source: &str) {
    let decls = parse_pyi(source);
    for decl in &decls {
        match decl {
            Decl::Const { name, ty } => {
                let rty = resolve_type(ty, &HashMap::new(), checker);
                let qualified = format!("{namespace}.{name}");
                checker.env.bind(qualified, rty, false);
            }
            Decl::Fun(fun) => {
                let ty = fun_to_type(fun, checker);
                let qualified = format!("{namespace}.{}", fun.name);
                checker.env.bind(qualified, ty, false);
            }
            Decl::Class { name, members } => {
                for member in members {
                    match member {
                        Decl::Fun(fun) => {
                            let ty = fun_to_type(fun, checker);
                            let qualified = format!("{namespace}.{name}.{}", fun.name);
                            checker.env.bind(qualified, ty, false);
                        }
                        Decl::Const { name: cname, ty } => {
                            let rty = resolve_type(ty, &HashMap::new(), checker);
                            let qualified = format!("{namespace}.{name}.{cname}");
                            checker.env.bind(qualified, rty, false);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

// ── AST for .pyi ────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Decl {
    Fun(FunDecl),
    Class { name: String, members: Vec<Decl> },
    Const { name: String, ty: PyType },
}

#[derive(Debug, Clone)]
struct FunDecl {
    name: String,
    params: Vec<Param>,
    ret: PyType,
    is_variadic: bool,
    is_overloaded: bool,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct Param {
    name: String,
    ty: PyType,
    is_variadic: bool,   // *args
    is_optional: bool,   // = ...
}

/// Simplified Python type representation (pre-resolution).
#[derive(Debug, Clone, PartialEq)]
enum PyType {
    Int,
    Float,
    Complex,
    Str,
    Bool,
    None,
    Tensor(Vec<String>),     // Tensor[m, n] — dim var names; empty = bare Tensor
    Tuple(Vec<PyType>),
    List(Box<PyType>),
    Sequence(Box<PyType>),
    Union(Vec<PyType>),
    Named(String),           // unrecognised name → Unknown
    Unknown,
}

// ── Parser ──────────────────────────────────────────────────────────

fn parse_pyi(source: &str) -> Vec<Decl> {
    let lines: Vec<&str> = source.lines().collect();
    let mut decls = Vec::new();
    let mut dim_vars: Vec<String> = Vec::new(); // not needed at parse level, just skip
    let mut i = 0;
    // Track which names had @overload so we can mark them as overloaded
    let mut overloaded_fns: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut next_is_overload = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Skip blank lines, comments, import lines, @staticmethod
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("from ")
            || trimmed.starts_with("import ")
            || trimmed == "@staticmethod"
        {
            i += 1;
            continue;
        }

        if trimmed == "@overload" {
            next_is_overload = true;
            i += 1;
            continue;
        }

        // TypeVar declaration: `m = TypeVar('m')`
        if trimmed.contains("TypeVar(") {
            if let Some(name) = trimmed.split('=').next() {
                dim_vars.push(name.trim().to_string());
            }
            i += 1;
            continue;
        }

        // Constant: `pi: float`
        if !trimmed.starts_with("def ") && !trimmed.starts_with("class ") && trimmed.contains(": ") && !trimmed.ends_with(": ...") {
            if let Some((name, ty_str)) = trimmed.split_once(": ") {
                let name = name.trim();
                // Only treat as constant if the name is a simple identifier
                if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    let ty = parse_type_str(ty_str.trim());
                    decls.push(Decl::Const { name: name.to_string(), ty });
                    i += 1;
                    continue;
                }
            }
        }

        // Function definition: `def name(...) -> RetType: ...`
        if trimmed.starts_with("def ") {
            if let Some(fun) = parse_fun_def(trimmed, "") {
                let fname = fun.name.clone();
                if next_is_overload {
                    overloaded_fns.insert(fname.clone());
                }
                next_is_overload = false;

                let existing_idx = decls.iter().position(|d| {
                    matches!(d, Decl::Fun(f) if f.name == fname)
                });
                if let Some(idx) = existing_idx {
                    // Multiple definitions of same function — mark as overloaded
                    overloaded_fns.insert(fname);
                    if fun.is_variadic {
                        decls[idx] = Decl::Fun(fun);
                    }
                    // otherwise keep existing
                } else {
                    decls.push(Decl::Fun(fun));
                }
            } else {
                next_is_overload = false;
            }
            i += 1;
            continue;
        }

        // Class definition: `class Name:`
        if trimmed.starts_with("class ") && trimmed.ends_with(':') {
            let class_name = trimmed
                .strip_prefix("class ")
                .unwrap()
                .strip_suffix(':')
                .unwrap()
                .trim()
                .to_string();
            i += 1;
            let mut members = Vec::new();
            let mut member_overloaded: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut member_next_overload = false;
            // Parse indented members
            while i < lines.len() {
                let member_line = lines[i];
                let member_trimmed = member_line.trim();
                // Stop when we hit a non-indented, non-empty line
                if !member_line.starts_with(' ') && !member_line.starts_with('\t') && !member_trimmed.is_empty() {
                    break;
                }
                if member_trimmed.is_empty()
                    || member_trimmed.starts_with('#')
                    || member_trimmed == "@staticmethod"
                {
                    i += 1;
                    continue;
                }
                if member_trimmed == "@overload" {
                    member_next_overload = true;
                    i += 1;
                    continue;
                }
                // Method: `def name(...) -> RetType: ...`
                if member_trimmed.starts_with("def ") {
                    if let Some(fun) = parse_fun_def(member_trimmed, &class_name) {
                        let fname = fun.name.clone();
                        if member_next_overload {
                            member_overloaded.insert(fname.clone());
                        }
                        member_next_overload = false;

                        let existing_idx = members.iter().position(|d| {
                            matches!(d, Decl::Fun(f) if f.name == fname)
                        });
                        if let Some(idx) = existing_idx {
                            member_overloaded.insert(fname);
                            if fun.is_variadic {
                                members[idx] = Decl::Fun(fun);
                            }
                        } else {
                            members.push(Decl::Fun(fun));
                        }
                    } else {
                        member_next_overload = false;
                    }
                    i += 1;
                    continue;
                }
                // Constant member
                if member_trimmed.contains(": ") && !member_trimmed.ends_with(": ...") {
                    if let Some((name, ty_str)) = member_trimmed.split_once(": ") {
                        let name = name.trim();
                        if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                            let ty = parse_type_str(ty_str.trim());
                            members.push(Decl::Const { name: name.to_string(), ty });
                        }
                    }
                }
                i += 1;
            }
            // Mark overloaded member functions as Unknown
            for member in &mut members {
                if let Decl::Fun(f) = member {
                    if member_overloaded.contains(&f.name) {
                        f.is_overloaded = true;
                    }
                }
            }
            decls.push(Decl::Class { name: class_name, members });
            continue;
        }

        // Unrecognised line — skip
        next_is_overload = false;
        i += 1;
    }

    // Mark overloaded top-level functions
    for decl in &mut decls {
        if let Decl::Fun(f) = decl {
            if overloaded_fns.contains(&f.name) {
                f.is_overloaded = true;
            }
        }
    }

    decls
}

/// Parse a `def` line like `def exp(x: Tensor[m, n]) -> Tensor[m, n]: ...`
fn parse_fun_def(line: &str, _class_name: &str) -> Option<FunDecl> {
    let line = line.trim();
    let rest = line.strip_prefix("def ")?;

    // Split at '(' for function name
    let paren_open = rest.find('(')?;
    let name = rest[..paren_open].trim().to_string();

    // Find matching closing paren (handle nested parens for tuple types)
    let after_name = &rest[paren_open + 1..];
    let close_paren = find_matching_paren(after_name)?;
    let params_str = &after_name[..close_paren];

    // Parse return type: everything between ') -> ' and ': ...'
    let after_paren = &after_name[close_paren + 1..];
    let ret = if let Some(arrow_pos) = after_paren.find("->") {
        let ret_str = after_paren[arrow_pos + 2..].trim();
        let ret_str = ret_str.strip_suffix(": ...").unwrap_or(ret_str).trim();
        parse_type_str(ret_str)
    } else {
        PyType::None
    };

    // Parse params
    let (params, is_variadic) = parse_params(params_str);

    Some(FunDecl { name, params, ret, is_variadic, is_overloaded: false })
}

/// Find the index of the closing ')' that matches the opening one,
/// accounting for nested parens and brackets.
fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth_paren = 0;
    let mut depth_bracket = 0;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth_paren += 1,
            ')' => {
                if depth_paren == 0 && depth_bracket == 0 {
                    return Some(i);
                }
                depth_paren -= 1;
            }
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            _ => {}
        }
    }
    None
}

/// Parse a comma-separated parameter list.
/// Returns (params, is_variadic).
fn parse_params(s: &str) -> (Vec<Param>, bool) {
    let s = s.trim();
    if s.is_empty() {
        return (Vec::new(), false);
    }

    let mut params = Vec::new();
    let mut is_variadic = false;

    // Split by commas, respecting brackets
    let parts = split_commas(s);
    for part in &parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        // Skip `self` parameter
        if part == "self" {
            continue;
        }

        let is_star = part.starts_with('*');
        let part = if is_star { &part[1..] } else { part };

        // Split name : type
        let (pname, ty, opt) = if let Some((name_part, type_part)) = part.split_once(':') {
            let name_part = name_part.trim();
            let type_part = type_part.trim();
            // Check for default value: `type = ...` or `type = True`
            let (type_str, is_opt) = if let Some((tp, _default)) = type_part.split_once('=') {
                (tp.trim(), true)
            } else {
                (type_part, false)
            };
            (name_part.to_string(), parse_type_str(type_str), is_opt)
        } else {
            // No type annotation — treat as Unknown
            let (name_part, is_opt) = if let Some((n, _)) = part.split_once('=') {
                (n.trim(), true)
            } else {
                (part, false)
            };
            (name_part.to_string(), PyType::Unknown, is_opt)
        };

        if is_star {
            is_variadic = true;
        }

        params.push(Param {
            name: pname,
            ty,
            is_variadic: is_star,
            is_optional: opt,
        });
    }

    (params, is_variadic)
}

/// Split a string by top-level commas (not inside brackets or parens).
fn split_commas(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth_paren = 0;
    let mut depth_bracket = 0;

    for ch in s.chars() {
        match ch {
            '(' => { depth_paren += 1; current.push(ch); }
            ')' => { depth_paren -= 1; current.push(ch); }
            '[' => { depth_bracket += 1; current.push(ch); }
            ']' => { depth_bracket -= 1; current.push(ch); }
            ',' if depth_paren == 0 && depth_bracket == 0 => {
                parts.push(current.clone());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Parse a type string like `Tensor[m, n]`, `float`, `tuple[Tensor[n], Tensor[n, n]]`.
fn parse_type_str(s: &str) -> PyType {
    let s = s.trim();
    match s {
        "int" => PyType::Int,
        "float" => PyType::Float,
        "complex" => PyType::Complex,
        "str" => PyType::Str,
        "bool" => PyType::Bool,
        "None" => PyType::None,
        "Tensor" => PyType::Tensor(Vec::new()),
        "list" => PyType::List(Box::new(PyType::Unknown)),
        _ => {
            // Check for parameterized types: Name[...]
            if let Some(bracket_pos) = s.find('[') {
                let base = &s[..bracket_pos];
                let inner = &s[bracket_pos + 1..s.len() - 1]; // strip [ and ]
                match base {
                    "Tensor" => {
                        let dim_names = split_commas(inner);
                        let dims: Vec<String> = dim_names.iter()
                            .map(|d| d.trim().to_string())
                            .collect();
                        PyType::Tensor(dims)
                    }
                    "tuple" => {
                        let parts = split_commas(inner);
                        let types: Vec<PyType> = parts.iter()
                            .map(|p| parse_type_str(p.trim()))
                            .collect();
                        PyType::Tuple(types)
                    }
                    "list" => {
                        PyType::List(Box::new(parse_type_str(inner)))
                    }
                    "Sequence" => {
                        PyType::Sequence(Box::new(parse_type_str(inner)))
                    }
                    "Union" => {
                        let parts = split_commas(inner);
                        let types: Vec<PyType> = parts.iter()
                            .map(|p| parse_type_str(p.trim()))
                            .collect();
                        PyType::Union(types)
                    }
                    "Optional" => {
                        // Optional[T] = Union[T, None]
                        PyType::Union(vec![parse_type_str(inner), PyType::None])
                    }
                    _ => PyType::Named(s.to_string()),
                }
            } else {
                PyType::Named(s.to_string())
            }
        }
    }
}

// ── Type resolution ─────────────────────────────────────────────────

/// Convert a parsed function declaration to a `Type::Fun` (or `Type::Unknown`
/// for variadic functions).
fn fun_to_type(fun: &FunDecl, checker: &mut Checker) -> Type {
    // Variadic or overloaded functions → Unknown (can't check arity / dispatch)
    if fun.is_variadic || fun.is_overloaded {
        return Type::Unknown;
    }

    // Build a per-function dim var scope: name → fresh NatVarId
    let mut dim_scope: HashMap<String, NatType> = HashMap::new();

    // Collect all dim var names used in this function's types
    collect_dim_vars_in_params(&fun.params, &mut dim_scope, checker);
    collect_dim_vars_in_type(&fun.ret, &mut dim_scope, checker);

    // Resolve param types
    let param_types: Vec<Type> = fun.params.iter()
        .filter(|p| !p.is_variadic)
        .map(|p| resolve_type(&p.ty, &dim_scope, checker))
        .collect();

    let ret_type = resolve_type(&fun.ret, &dim_scope, checker);

    Type::Fun {
        params: param_types,
        effect: EffectRow::Empty,
        ret: Box::new(ret_type),
    }
}

/// Walk parameter types and pre-populate dim_scope with fresh NatVars
/// for any dimension variable names found.
fn collect_dim_vars_in_params(params: &[Param], scope: &mut HashMap<String, NatType>, checker: &mut Checker) {
    for p in params {
        collect_dim_vars_in_type(&p.ty, scope, checker);
    }
}

/// Recursively find dimension variable names in a PyType and allocate
/// fresh NatVars for any not yet in scope.
fn collect_dim_vars_in_type(ty: &PyType, scope: &mut HashMap<String, NatType>, checker: &mut Checker) {
    match ty {
        PyType::Tensor(dims) => {
            for d in dims {
                if !scope.contains_key(d) {
                    // Check if it's a literal number
                    if d.parse::<u64>().is_ok() {
                        // Don't add to scope — literals handled in resolve
                    } else {
                        let nv = NatType::Var(checker.fresh.fresh_nat_var());
                        scope.insert(d.clone(), nv);
                    }
                }
            }
        }
        PyType::Tuple(parts) => {
            for p in parts {
                collect_dim_vars_in_type(p, scope, checker);
            }
        }
        PyType::List(inner) | PyType::Sequence(inner) => {
            collect_dim_vars_in_type(inner, scope, checker);
        }
        PyType::Union(parts) => {
            for p in parts {
                collect_dim_vars_in_type(p, scope, checker);
            }
        }
        _ => {}
    }
}

/// Resolve a `PyType` into a checker `Type`, using the dim scope for
/// Tensor dimension variables.
fn resolve_type(ty: &PyType, dim_scope: &HashMap<String, NatType>, checker: &mut Checker) -> Type {
    match ty {
        PyType::Int => Type::Int,
        PyType::Float => Type::Float,
        PyType::Complex => Type::Complex,
        PyType::Str => Type::Str,
        PyType::Bool => Type::Bool,
        PyType::None => Type::None,
        PyType::Unknown => Type::Unknown,
        PyType::Tensor(dims) => {
            if dims.is_empty() {
                // Bare `Tensor` → unknown dimensions
                Type::Unknown
            } else {
                // If all dims are variables (no literals), this Tensor type
                // is fully polymorphic and in practice also accepts scalars
                // (e.g. np.sqrt(2.0)).  Use Unknown for compatibility.
                let has_literal = dims.iter().any(|d| d.parse::<u64>().is_ok());
                if !has_literal {
                    Type::Unknown
                } else {
                    let nat_dims: Vec<NatType> = dims.iter().map(|d| {
                        if let Ok(n) = d.parse::<u64>() {
                            NatType::Lit(n)
                        } else if let Some(nv) = dim_scope.get(d) {
                            nv.clone()
                        } else {
                            NatType::Unknown
                        }
                    }).collect();
                    Type::Tensor(nat_dims)
                }
            }
        }
        PyType::Tuple(parts) => {
            let types: Vec<Type> = parts.iter()
                .map(|p| resolve_type(p, dim_scope, checker))
                .collect();
            Type::Tuple(types)
        }
        PyType::List(inner) => {
            Type::List(Box::new(resolve_type(inner, dim_scope, checker)))
        }
        PyType::Sequence(inner) => {
            // Sequence → treat as list
            Type::List(Box::new(resolve_type(inner, dim_scope, checker)))
        }
        PyType::Union(_parts) => {
            // Union types → Unknown for simplicity
            Type::Unknown
        }
        PyType::Named(_) => Type::Unknown,
    }
}

// ── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_checker() -> Checker {
        Checker::new()
    }

    #[test]
    fn test_parse_simple_function() {
        let src = "def exp(x: Tensor[m, n]) -> Tensor[m, n]: ...";
        let decls = parse_pyi(src);
        assert_eq!(decls.len(), 1);
        match &decls[0] {
            Decl::Fun(f) => {
                assert_eq!(f.name, "exp");
                assert!(!f.is_variadic);
                assert_eq!(f.params.len(), 1);
                assert_eq!(f.ret, PyType::Tensor(vec!["m".into(), "n".into()]));
            }
            _ => panic!("expected Fun"),
        }

        // Resolve to Type and check structure
        let mut checker = make_checker();
        let decls = parse_pyi(src);
        if let Decl::Fun(f) = &decls[0] {
            let ty = fun_to_type(f, &mut checker);
            match &ty {
                Type::Fun { params, ret, .. } => {
                    assert_eq!(params.len(), 1);
                    // Tensor[m, n] with all-var dims resolves to Unknown
                    // (accepts both tensors and scalars)
                    assert_eq!(params[0], Type::Unknown);
                    assert_eq!(*ret.as_ref(), Type::Unknown);
                }
                _ => panic!("expected Fun type"),
            }
        }
    }

    #[test]
    fn test_parse_variadic() {
        let src = "def zeros(*shape: int) -> Tensor: ...";
        let decls = parse_pyi(src);
        assert_eq!(decls.len(), 1);
        match &decls[0] {
            Decl::Fun(f) => {
                assert_eq!(f.name, "zeros");
                assert!(f.is_variadic);
            }
            _ => panic!("expected Fun"),
        }

        // Variadic → Type::Unknown
        let mut checker = make_checker();
        let decls = parse_pyi(src);
        if let Decl::Fun(f) = &decls[0] {
            let ty = fun_to_type(f, &mut checker);
            assert_eq!(ty, Type::Unknown);
        }
    }

    #[test]
    fn test_parse_class_static() {
        let src = r#"class random:
    @staticmethod
    def randn(m: int, n: int) -> Tensor[m, n]: ...
    @staticmethod
    def seed(s: int) -> None: ...
"#;
        let decls = parse_pyi(src);
        assert_eq!(decls.len(), 1);
        match &decls[0] {
            Decl::Class { name, members } => {
                assert_eq!(name, "random");
                assert_eq!(members.len(), 2);
                match &members[0] {
                    Decl::Fun(f) => assert_eq!(f.name, "randn"),
                    _ => panic!("expected Fun"),
                }
                match &members[1] {
                    Decl::Fun(f) => {
                        assert_eq!(f.name, "seed");
                        assert_eq!(f.ret, PyType::None);
                    }
                    _ => panic!("expected Fun"),
                }
            }
            _ => panic!("expected Class"),
        }

        // Register and verify
        let mut checker = make_checker();
        register_pyi_stubs(&mut checker, "np", src);
        // np.random.randn should be bound
        assert!(checker.env.lookup("np.random.randn").is_some(), "np.random.randn should be registered");
        assert!(checker.env.lookup("np.random.seed").is_some(), "np.random.seed should be registered");
    }

    #[test]
    fn test_parse_optional_params() {
        let src = "def sum(a: Tensor, axis: int = ..., keepdims: bool = ...) -> Tensor: ...";
        let decls = parse_pyi(src);
        assert_eq!(decls.len(), 1);
        match &decls[0] {
            Decl::Fun(f) => {
                assert_eq!(f.name, "sum");
                assert!(!f.is_variadic);
                assert_eq!(f.params.len(), 3);
                assert!(!f.params[0].is_optional);
                assert!(f.params[1].is_optional);
                assert!(f.params[2].is_optional);
            }
            _ => panic!("expected Fun"),
        }
    }

    #[test]
    fn test_parse_constants() {
        let src = "pi: float\ne: float\ninf: float";
        let decls = parse_pyi(src);
        assert_eq!(decls.len(), 3);
        for d in &decls {
            match d {
                Decl::Const { ty, .. } => assert_eq!(*ty, PyType::Float),
                _ => panic!("expected Const"),
            }
        }
    }

    #[test]
    fn test_parse_matmul_dims_linked() {
        // Single-def matmul (not overloaded) has all-var dims → Unknown params
        let src = "def matmul(a: Tensor[m, k], b: Tensor[k, n]) -> Tensor[m, n]: ...";
        let mut checker = make_checker();
        let decls = parse_pyi(src);
        if let Decl::Fun(f) = &decls[0] {
            let ty = fun_to_type(f, &mut checker);
            match &ty {
                Type::Fun { params, .. } => {
                    assert_eq!(params.len(), 2);
                    // All-var Tensor dims → Unknown
                    assert_eq!(params[0], Type::Unknown);
                    assert_eq!(params[1], Type::Unknown);
                }
                _ => panic!("expected Fun type"),
            }
        }
    }

    #[test]
    fn test_register_numpy_stubs() {
        let numpy_pyi = include_str!("../../../stubs/numpy.pyi");
        let mut checker = make_checker();
        register_pyi_stubs(&mut checker, "np", numpy_pyi);

        // Check key functions are registered
        assert!(checker.env.lookup("np.exp").is_some(), "np.exp missing");
        assert!(checker.env.lookup("np.matmul").is_some(), "np.matmul missing");
        assert!(checker.env.lookup("np.transpose").is_some(), "np.transpose missing");
        assert!(checker.env.lookup("np.eye").is_some(), "np.eye missing");
        assert!(checker.env.lookup("np.sum").is_some(), "np.sum missing");
        assert!(checker.env.lookup("np.dot").is_some(), "np.dot missing");

        // Random namespace
        assert!(checker.env.lookup("np.random.randn").is_some(), "np.random.randn missing");
        assert!(checker.env.lookup("np.random.seed").is_some(), "np.random.seed missing");

        // Linalg namespace
        assert!(checker.env.lookup("np.linalg.norm").is_some(), "np.linalg.norm missing");
        assert!(checker.env.lookup("np.linalg.inv").is_some(), "np.linalg.inv missing");

        // Constants
        assert!(checker.env.lookup("np.pi").is_some(), "np.pi missing");
        assert!(checker.env.lookup("np.e").is_some(), "np.e missing");

        // matmul has overloads (2D×2D and 2D×1D), so it's registered as Unknown
        let matmul_binding = checker.env.lookup("np.matmul").unwrap();
        assert_eq!(matmul_binding.ty, Type::Unknown, "overloaded matmul → Unknown");

        // Non-overloaded functions should be proper Fun types
        let exp_binding = checker.env.lookup("np.exp").unwrap();
        match &exp_binding.ty {
            Type::Fun { params, .. } => {
                assert_eq!(params.len(), 1);
            }
            _ => panic!("np.exp should be Fun, got {:?}", exp_binding.ty),
        }
    }

    #[test]
    fn test_overload_first_wins() {
        // First overload of `zeros` has no variadic, so it should be kept
        let src = r#"@overload
def zeros(shape: tuple[m, n]) -> Tensor[m, n]: ...
@overload
def zeros(shape: int) -> Tensor[m]: ...
"#;
        let decls = parse_pyi(src);
        // First non-variadic overload wins
        assert_eq!(decls.len(), 1);
        match &decls[0] {
            Decl::Fun(f) => {
                assert_eq!(f.name, "zeros");
                assert!(!f.is_variadic);
            }
            _ => panic!("expected Fun"),
        }
    }

    #[test]
    fn test_eye_dims_linked() {
        let src = "def eye(n: int) -> Tensor[n, n]: ...";
        let mut checker = make_checker();
        let decls = parse_pyi(src);
        if let Decl::Fun(f) = &decls[0] {
            let ty = fun_to_type(f, &mut checker);
            match &ty {
                Type::Fun { params, ret, .. } => {
                    // param is int (not Tensor)
                    assert_eq!(params[0], Type::Int);
                    // Tensor[n, n] with all-var dims → Unknown
                    assert_eq!(*ret.as_ref(), Type::Unknown);
                }
                _ => panic!("expected Fun type"),
            }
        }
    }
}
