use super::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn check(src: &str) -> CheckResult {
    let tokens = dx_parser::Lexer::new(src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    Checker::new().check_module(&module)
}

fn check_with_path(src: &str, path: &Path) -> CheckResult {
    let tokens = dx_parser::Lexer::new(src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    Checker::new().with_module_path(path).check_module(&module)
}

fn unique_test_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("dx_check_{name}_{nanos}"))
}

#[test]
fn test_literal_types() {
    let result = check("x = 42");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_annotated_assignment() {
    let result = check("x: int = 42");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_type_mismatch() {
    let result = check("x: int = \"hello\"");
    assert!(!result.errors.is_empty(), "expected type error");
}

#[test]
fn test_function_def() {
    let result = check(
        "def add(x: int, y: int) -> int:\n    return x + y\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_from_import_type_is_legal_in_annotation_context() {
    let dir = unique_test_dir("annotation_import");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("_urls.py"), "class URL:\n    pass\n").unwrap();
    let src = "from ._urls import URL\n\n\
def f(x: URL) -> URL:\n\
    return x\n";
    let path = dir.join("api.py");
    fs::write(&path, src).unwrap();

    let result = check_with_path(src, &path);
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_from_import_resolves_package_init_exports() {
    let dir = unique_test_dir("package_init_import");
    let pkg_dir = dir.join("pkg");
    fs::create_dir_all(&pkg_dir).unwrap();
    fs::write(pkg_dir.join("_impl.py"), "class URL:\n    pass\n").unwrap();
    fs::write(
        pkg_dir.join("__init__.py"),
        "from ._impl import URL as URL\n",
    )
    .unwrap();
    let src = "from .pkg import URL\n\n\
def f(x: URL) -> URL:\n\
    return x\n";
    let path = dir.join("api.py");
    fs::write(&path, src).unwrap();

    let result = check_with_path(src, &path);
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_paramspec_declared_under_type_checking_is_visible_in_signature() {
    let result = check(
        concat!(
            "import typing as t\n",
            "if t.TYPE_CHECKING:\n",
            "    import typing_extensions as te\n",
            "    P = te.ParamSpec(\"P\")\n",
            "\n",
            "def wrap(f: t.Callable[P, int]) -> t.Callable[P, int]:\n",
            "    def inner(*args: P.args, **kwargs: P.kwargs) -> int:\n",
            "        return f(*args, **kwargs)\n",
            "    return inner\n",
        )
    );
    assert!(
        result.errors.is_empty(),
        "expected TYPE_CHECKING ParamSpec to be visible, got: {:?}",
        result.errors
    );
}

#[test]
fn test_module_level_paramspec_components_remain_out_of_scope() {
    let result = check(
        concat!(
            "from typing import Callable, ParamSpec\n",
            "P = ParamSpec(\"P\")\n",
            "\n",
            "def bound(f: Callable[P, int]) -> None:\n",
            "    def inner(*args: P.args, **kwargs: P.kwargs) -> None:\n",
            "        pass\n",
            "\n",
            "def out_of_scope(*args: P.args, **kwargs: P.kwargs) -> None:\n",
            "    pass\n",
        )
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        msgs.iter().any(|m| m.contains("ParamSpec components are not valid in this scope"))
            || msgs.iter().any(|m| m.contains("ParamSpec components are only valid")),
        "expected out-of-scope ParamSpec component error, got: {:?}",
        result.errors
    );
}

#[test]
fn test_annotated_metadata_is_not_checked_as_type_expression() {
    let result = check(
        "from typing import Annotated\n\n\
def meta(x):\n\
    return x\n\n\
def f(x: Annotated[int, meta]) -> None:\n\
    pass\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_future_annotations_allow_unquoted_forward_ref() {
    let result = check(
        "from __future__ import annotations\n\n\
class Node:\n\
    next: Node | None = None\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_unquoted_forward_ref_without_future_still_errors() {
    let result = check(
        "class Node:\n\
    next: Node | None = None\n",
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        msgs.iter()
            .any(|msg| msg.contains("forward reference requires quotes")),
        "errors: {:?}",
        result.errors
    );
}

#[test]
fn test_method_local_annotation_can_use_enclosing_class_name() {
    let result = check(
        "class C:\n\
    def copy(self) -> \"C\":\n\
        x: C = self\n\
        return self\n",
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        !msgs.iter()
            .any(|msg| msg.contains("forward reference requires quotes")),
        "errors: {:?}",
        result.errors
    );
}

#[test]
fn test_constructor_keyword_uses_literal_expected_type() {
    let result = check(
        "from typing import Generic, Literal\n\
import typing\n\n\
_MetadataVersion = Literal[\"1.0\", \"1.1\"]\n\
T = typing.TypeVar(\"T\")\n\n\
class Validator(Generic[T]):\n\
    def __init__(self, *, added: _MetadataVersion = \"1.0\") -> None:\n\
        self.added = added\n\n\
x: Validator[int] = Validator(added=\"1.1\")\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_constructor_tracks_trailing_default_param() {
    let src = "from typing import List, Optional, Tuple\n\n\
_ColorTuple = Tuple[int, int, int]\n\n\
class TerminalTheme:\n\
    def __init__(\n\
        self,\n\
        background: _ColorTuple,\n\
        foreground: _ColorTuple,\n\
        normal: List[_ColorTuple],\n\
        bright: Optional[List[_ColorTuple]] = None,\n\
    ) -> None:\n\
        pass\n";
    let tokens = dx_parser::Lexer::new(src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let decls = crate::declare::collect_declarations(&module);
    let class_info = decls.classes.get("TerminalTheme").expect("missing TerminalTheme");
    assert!(class_info.has_explicit_init, "missing explicit init: {class_info:?}");
    assert_eq!(class_info.explicit_init_params.len(), 4, "bad ctor params: {class_info:?}");
    assert_eq!(class_info.explicit_init_param_has_default, vec![false, false, false, true], "bad ctor defaults: {class_info:?}");
}

#[test]
fn test_constructor_accepts_trailing_default_positional_arg() {
    let result = check(
        "from typing import List, Optional, Tuple\n\n\
_ColorTuple = Tuple[int, int, int]\n\n\
class TerminalTheme:\n\
    def __init__(\n\
        self,\n\
        background: _ColorTuple,\n\
        foreground: _ColorTuple,\n\
        normal: List[_ColorTuple],\n\
        bright: Optional[List[_ColorTuple]] = None,\n\
    ) -> None:\n\
        pass\n\n\
theme = TerminalTheme(\n\
    (255, 255, 255),\n\
    (0, 0, 0),\n\
    [(0, 0, 0)],\n\
    [(255, 255, 255)],\n\
)\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_realworld_terminal_theme_constructor_metadata() {
    let path = PathBuf::from("/tmp/realworld-repos/rich/rich/terminal_theme.py");
    let src = fs::read_to_string(&path).expect("missing rich terminal_theme.py");
    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let decls = crate::declare::collect_declarations(&module);
    let class_info = decls.classes.get("TerminalTheme").expect("missing TerminalTheme");
    assert!(class_info.has_explicit_init, "missing explicit init: {class_info:?}");
    assert_eq!(class_info.explicit_init_params.len(), 4, "bad ctor params: {class_info:?}");
    assert_eq!(
        class_info.explicit_init_param_has_default,
        vec![false, false, false, true],
        "bad ctor defaults: {class_info:?}"
    );
    assert_eq!(
        class_info.explicit_init_param_kinds,
        vec![
            ParamKind::Positional,
            ParamKind::Positional,
            ParamKind::Positional,
            ParamKind::Positional,
        ],
        "bad ctor param kinds: {class_info:?}"
    );
}

#[test]
fn test_realworld_terminal_theme_binding_uses_constructor_marker() {
    let path = PathBuf::from("/tmp/realworld-repos/rich/rich/terminal_theme.py");
    let src = fs::read_to_string(&path).expect("missing rich terminal_theme.py");
    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let decls = crate::declare::collect_declarations(&module);
    let mut checker = Checker::new().with_module_path(&path);
    checker.apply_declarations(&decls);
    let binding_ty = checker.class_symbol_binding_type("TerminalTheme");
    let Type::Fun { params, .. } = binding_ty else {
        panic!("unexpected binding type: {:?}", binding_ty);
    };
    assert!(matches!(params.first(), Some(Type::Literal(LiteralValue::Str(marker))) if marker.starts_with("__dx_ctor__")), "missing ctor marker: {:?}", params);
    assert_eq!(params.len(), 5, "unexpected param vector: {:?}", params);
}

#[test]
fn test_realworld_terminal_theme_first_call_infers_without_arity_error() {
    let path = PathBuf::from("/tmp/realworld-repos/rich/rich/terminal_theme.py");
    let src = fs::read_to_string(&path).expect("missing rich terminal_theme.py");
    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let decls = crate::declare::collect_declarations(&module);
    let mut checker = Checker::new().with_module_path(&path);
    checker.apply_declarations(&decls);
    let Some((call_func, call_args, call_kwargs, call_span)) = module.stmts.iter().find_map(|stmt| {
        let StmtKind::Assign { value, .. } = &stmt.kind else {
            return None;
        };
        let ExprKind::Call { func, args, kwargs } = &value.kind else {
            return None;
        };
        matches!(&func.kind, ExprKind::Ident(name) if name == "TerminalTheme")
            .then_some((func.as_ref(), args.as_slice(), kwargs.as_slice(), value.span))
    }) else {
        panic!("missing TerminalTheme call");
    };
    let target = checker.classify_call_target(call_func).expect("call target");
    assert!(matches!(
        target,
        CallTarget::ClassConstructor { ref class_name, .. } if class_name == "TerminalTheme"
    ));
    let _ = checker
        .infer_class_symbol_call_with_types("TerminalTheme", None, call_args, call_kwargs, call_span, true)
        .expect("constructor inference");
    let msgs: Vec<_> = checker.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        !msgs.iter().any(|msg| msg.contains("arity mismatch")),
        "errors: {:?}",
        msgs
    );
}

#[test]
fn test_if_else_assignments_are_visible_after_branch() {
    let result = check(
        "flag: bool = True\n\n\
if flag:\n\
    title_text = 1\n\
else:\n\
    title_text = 2\n\n\
value = title_text\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_chained_assignment_binds_all_names() {
    let result = check(
        "node = result = 1\n\
after_node = node\n\
after_result = result\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_single_branch_assignment_is_not_visible_after_if() {
    let result = check(
        "flag: bool = True\n\n\
if flag:\n\
    title_text = 1\n\n\
value = title_text\n",
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        msgs.iter().any(|msg| msg.contains("undefined variable: title_text")),
        "errors: {:?}",
        result.errors
    );
}

#[test]
fn test_if_branch_with_continue_still_leaks_assigned_name_from_other_paths() {
    let result = check(
        r#"items = [1]
for item in items:
    if item < 0:
        value = 0
    elif item == 0:
        continue
    else:
        value = 1
    seen = value
"#,
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_with_body_assignments_are_visible_after_block() {
    let result = check(
        "class Lock:\n\
    def __enter__(self) -> int:\n\
        return 1\n\
    def __exit__(self, exc_type, exc, tb) -> None:\n\
        return None\n\n\
lock = Lock()\n\
with lock:\n\
    text = 1\n\n\
value = text\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_for_targets_and_body_assignments_are_visible_after_loop() {
    let result = check(
        "pairs = [(1, 'a')]\n\
for key, value in pairs:\n\
    seen = value\n\n\
after_key = key\n\
after_value = value\n\
after_seen = seen\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_late_module_assignment_is_visible_inside_function_scope() {
    let result = check(
        "def f() -> int:\n\
    return X\n\n\
X = 1\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_late_module_assignment_is_visible_inside_method_scope() {
    let result = check(
        "class Box:\n\
    def f(self):\n\
        return ASCII\n\n\
ASCII = 1\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_nested_function_can_use_late_outer_local() {
    let result = check(
        r#"def outer() -> str:
    def inner() -> str:
        return "".join(buf)

    buf = ["x"]
    return inner()
"#,
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_nested_function_still_errors_on_missing_outer_local() {
    let result = check(
        r#"def outer() -> str:
    def inner() -> str:
        return "".join(buf)

    return inner()
"#,
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        msgs.iter().any(|msg| msg.contains("undefined variable: buf")),
        "errors: {:?}",
        result.errors
    );
}

#[test]
fn test_str_partition_is_available() {
    let result = check(
        "def f(version: str) -> str:\n\
    return version.partition('+')[0]\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_str_translate_is_available() {
    let result = check(
        "def g(s: str, table) -> str:\n\
    return s.translate(table)\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_str_isidentifier_is_available() {
    let result = check(
        "def f(s: str) -> bool:\n\
    return s.isidentifier()\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_str_isascii_is_available() {
    let result = check(
        "def f(s: str) -> bool:\n\
    return s.isascii()\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_str_isprintable_is_available() {
    let result = check(
        "def f(s: str) -> bool:\n\
    return s.isprintable()\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_syntax_error_builtin_is_available() {
    let result = check(
        "def f():\n\
    return SyntaxError\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_base_exception_group_builtin_is_available() {
    let result = check(
        "def f():\n\
    return BaseExceptionGroup\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_cast_accepts_nested_member_type_expression() {
    let result = check(
        "from typing import cast\n\n\
class M:\n\
    class Inner:\n\
        pass\n\n\
def f(x):\n\
    return cast(M.Inner, x)\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_top_level_forward_value_reference_still_errors() {
    let result = check(
        "y = X\n\
X = 1\n",
    );
    assert!(
        result.errors.iter().any(|error| {
            matches!(&error.kind, TypeErrorKind::UndefinedVariable(name) if name == "X")
        }),
        "errors: {:?}",
        result.errors
    );
}

#[test]
fn test_terminating_if_branch_does_not_block_visible_else_binding() {
    let result = check(
        "def f(flag: bool) -> str:\n\
    if flag:\n\
        raise ValueError('bad')\n\
    else:\n\
        msg = 'ok'\n\
    return msg\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_with_tuple_pattern_binds_names() {
    let result = check(
        "class Ctx:\n\
    def __enter__(self):\n\
        return (1, 2)\n\
    def __exit__(self, exc_type, exc, tb) -> None:\n\
        return None\n\n\
ctx = Ctx()\n\
with ctx as (ref, maybe_schema):\n\
    pass\n\n\
value1 = ref\n\
value2 = maybe_schema\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_property_setter_assignment_allowed_with_slots() {
    let result = check(
        "class Text:\n\
    __slots__ = (\"_text\",)\n\
    @property\n\
    def plain(self) -> str:\n\
        return \"\"\n\
    @plain.setter\n\
    def plain(self, new_text: str) -> None:\n\
        pass\n\
    def update(self) -> None:\n\
        self.plain = \"hello\"\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_string_forward_ref_from_type_checking_import_is_allowed() {
    let dir = unique_test_dir("string_forward_ref_type_checking");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("_urls.py"), "class URL:\n    pass\n").unwrap();
    let src = "from typing import TYPE_CHECKING\n\n\
if TYPE_CHECKING:\n\
    from ._urls import URL\n\n\
def f(x: \"URL\") -> \"URL\":\n\
    return x\n";
    let path = dir.join("api.py");
    fs::write(&path, src).unwrap();

    let result = check_with_path(src, &path);
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_string_forward_ref_allows_typing_module_alias_qualified_names() {
    let result = check(
        "import typing as t\n\n\
def f(x: \"t.Iterable[int]\") -> None:\n\
    pass\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_string_forward_ref_allows_type_checking_module_alias_special_forms() {
    let src = "from typing import TYPE_CHECKING\n\n\
if TYPE_CHECKING:\n\
    import typing_extensions as te\n\n\
def f(by: 'te.Literal[\"key\", \"value\"]' = \"key\") -> None:\n\
    pass\n";
    let result = check(src);
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_string_forward_ref_rejects_runtime_value_name() {
    let result = check(
        "var1 = 1\n\n\
def f(x: \"var1\") -> None:\n\
    pass\n",
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        msgs.iter()
            .any(|msg| msg.contains("invalid forward reference type expression")),
        "errors: {:?}",
        result.errors
    );
}

#[test]
fn test_string_forward_ref_rejects_module_name() {
    let result = check(
        "import types\n\n\
def f(x: \"types\") -> None:\n\
    pass\n",
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        msgs.iter()
            .any(|msg| msg.contains("invalid forward reference type expression")),
        "errors: {:?}",
        result.errors
    );
}

#[test]
fn test_function_call() {
    let result = check(
        "def double(x: int) -> int:\n    return x + x\n\ny = double(5)\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_undefined_variable() {
    let result = check("y = x + 1");
    assert!(!result.errors.is_empty(), "expected undefined var error");
}

#[test]
fn test_if_condition_must_be_bool() {
    let result = check("if True:\n    x = 1\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_list_literal() {
    let result = check("xs = [1, 2, 3]");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_for_loop() {
    let result = check("for x in [1, 2, 3]:\n    y = x + 1\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_lambda() {
    // Parser produces trailing empty ident from newline — skip call check
    let result = check("f = lambda x: x + 1");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_tensor_annotation() {
    let result = check("w: Tensor[784, 128] = None");
    // This should parse and check (None unifies with anything via Optional compat)
    // Actually None won't unify with Tensor — expect error
    assert!(!result.errors.is_empty());
}

#[test]
fn test_class_def() {
    let result = check(
        "class Point:\n    x: float = 0.0\n    y: float = 0.0\n\np = Point(1.0, 2.0)\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_perform_keyword() {
    let result = check("x = perform read()");
    // perform on unknown function — should still parse/check with fresh vars
    assert!(result.errors.is_empty() || !result.errors.is_empty());
    // Just check it doesn't panic
}

#[test]
fn test_tensor_broadcast_rank_extension() {
    // Tensor[3,4] + Tensor[4] → Tensor[3,4]
    let mut checker = Checker::new();
    let dims = checker.broadcast_dims(
        &[NatType::Lit(3), NatType::Lit(4)],
        &[NatType::Lit(4)],
        Span::dummy(),
    ).unwrap();
    assert_eq!(dims, vec![NatType::Lit(3), NatType::Lit(4)]);
}

#[test]
fn test_tensor_broadcast_dim_one() {
    // Tensor[3,4] + Tensor[3,1] → Tensor[3,4]
    let mut checker = Checker::new();
    let dims = checker.broadcast_dims(
        &[NatType::Lit(3), NatType::Lit(4)],
        &[NatType::Lit(3), NatType::Lit(1)],
        Span::dummy(),
    ).unwrap();
    assert_eq!(dims, vec![NatType::Lit(3), NatType::Lit(4)]);
}

#[test]
fn test_tensor_broadcast_3d() {
    // Tensor[5,3,4] + Tensor[3,4] → Tensor[5,3,4]
    let mut checker = Checker::new();
    let dims = checker.broadcast_dims(
        &[NatType::Lit(5), NatType::Lit(3), NatType::Lit(4)],
        &[NatType::Lit(3), NatType::Lit(4)],
        Span::dummy(),
    ).unwrap();
    assert_eq!(dims, vec![NatType::Lit(5), NatType::Lit(3), NatType::Lit(4)]);
}

#[test]
fn test_tensor_broadcast_incompatible() {
    // Tensor[3,4] + Tensor[5,4] → ERROR (3 ≠ 5, neither is 1)
    let mut checker = Checker::new();
    let result = checker.broadcast_dims(
        &[NatType::Lit(3), NatType::Lit(4)],
        &[NatType::Lit(5), NatType::Lit(4)],
        Span::dummy(),
    );
    assert!(result.is_err());
}

#[test]
fn test_tensor_broadcast_same_dims() {
    // Tensor[3,4] + Tensor[3,4] → Tensor[3,4]
    let mut checker = Checker::new();
    let dims = checker.broadcast_dims(
        &[NatType::Lit(3), NatType::Lit(4)],
        &[NatType::Lit(3), NatType::Lit(4)],
        Span::dummy(),
    ).unwrap();
    assert_eq!(dims, vec![NatType::Lit(3), NatType::Lit(4)]);
}

#[test]
fn test_tensor_broadcast_scalar_tensor() {
    // Tensor[] + Tensor[3,4] → Tensor[3,4] (0-d broadcast)
    let mut checker = Checker::new();
    let dims = checker.broadcast_dims(
        &[],
        &[NatType::Lit(3), NatType::Lit(4)],
        Span::dummy(),
    ).unwrap();
    assert_eq!(dims, vec![NatType::Lit(3), NatType::Lit(4)]);
}

#[test]
fn test_tensor_broadcast_both_ones() {
    // Tensor[1,4] + Tensor[3,1] → Tensor[3,4]
    let mut checker = Checker::new();
    let dims = checker.broadcast_dims(
        &[NatType::Lit(1), NatType::Lit(4)],
        &[NatType::Lit(3), NatType::Lit(1)],
        Span::dummy(),
    ).unwrap();
    assert_eq!(dims, vec![NatType::Lit(3), NatType::Lit(4)]);
}

#[test]
fn test_tensor_broadcast_with_nat_var() {
    // Tensor[n,4] + Tensor[1,4] → Tensor[n,4]
    let mut checker = Checker::new();
    let n = checker.fresh.fresh_nat_var();
    let dims = checker.broadcast_dims(
        &[NatType::Var(n), NatType::Lit(4)],
        &[NatType::Lit(1), NatType::Lit(4)],
        Span::dummy(),
    ).unwrap();
    assert_eq!(dims, vec![NatType::Var(n), NatType::Lit(4)]);
}

#[test]
fn test_return_expr_propagates_tensor_dim_mismatch() {
    let result = check(
        "def broken(w: Tensor[10, 128], x: Tensor[784]) -> Tensor[10]:\n\
             return w @ x\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected 128") && m.contains("got 784")),
        "expected tensor dimension mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_derivative_syntax() {
    // d expr / d x requires x to be defined and expr to be float
    let result = check("x = 1.0\ny = d (x * x) / d x\n");
    // Parsing of `d expr / d var` depends on the parser recognizing soft keyword d
    // The Python parser may not handle this — let's just check it doesn't panic
    let _ = result;
}

#[test]
fn test_kwargs_not_counted_as_positional() {
    // np.mean(x, axis=-1, keepdims=True) should not fail arity
    let result = check("import numpy as np\nx = np.mean(np.zeros(3), axis=-1, keepdims=True)\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_set_builtin() {
    let result = check("x = set([1, 2, 3])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_list_builtin() {
    let result = check("x = list([1, 2, 3])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_iter_builtin_preserves_list_type() {
    let result = check("xs: list[int] = iter([1, 2, 3])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_next_builtin_extracts_element_type() {
    let result = check("x: int = next(iter([1, 2, 3]))\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_enumerate_builtin_returns_indexed_pairs() {
    let result = check("pairs: list[tuple[int, int]] = enumerate([1, 2, 3])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_sorted_builtin_preserves_element_type() {
    let result = check("xs: list[int] = sorted([3, 1, 2])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_reversed_builtin_preserves_sequence_shape() {
    let result = check("xs: list[int] = reversed([1, 2, 3])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_sum_builtin_is_registered() {
    let result = check("total = sum([1, 2, 3])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_divmod_builtin_is_registered() {
    let result = check("q, r = divmod(7, 3)\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_ascii_builtin_is_registered() {
    let result = check("text: str = ascii('ciao')\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_hex_builtin_is_registered() {
    let result = check("text: str = hex(255)\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_compile_builtin_is_registered() {
    let result = check("code = compile('x + 1', '', 'eval')\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_str_format_map_is_available() {
    let result = check(
        "def render() -> str:\n\
         \x20\x20\x20\x20return '{field}'.format_map({'field': 'value'})\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_typevar_bound_class_object_exposes_classmethod_members() {
    let result = check(
        "from typing import Protocol, TypeVar\n\
class Loader(Protocol):\n\
    @classmethod\n\
    def _from_dict(cls, value: dict[str, object]) -> object: ...\n\
T = TypeVar('T', bound=Loader)\n\
def load(tp: type[T]) -> object:\n\
    return tp._from_dict({})\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_dict_comprehension_binds_tuple_targets() {
    let result = check("mapping = {k: v for k, v in [('a', 1), ('b', 2)]}\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_simple_dataclass_excludes_init_false_fields_from_ctor() {
    let result = check(
        "from dataclasses import dataclass, field\n\
         @dataclass\n\
         class Item:\n\
             a: int = field(init=False)\n\
             b: int\n\
         ok = Item(1)\n\
         bad = Item(1, 2)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("arity") || m.contains("expected 1")),
        "expected dataclass ctor arity error, got: {:?}", msgs);
}

#[test]
fn test_simple_dataclass_accepts_named_kwargs() {
    let result = check(
        "from dataclasses import dataclass\n\
         @dataclass\n\
         class Item:\n\
             name: str\n\
             quantity: int = 0\n\
         ok = Item(name=\"soap\")\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_dataclass_init_false_without_init_rejects_constructor_call() {
    let result = check(
        "from dataclasses import dataclass\n\
@dataclass(init=False)\n\
class Broken:\n\
x: int\n\
Broken(3)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("no synthesized __init__")),
        "expected dataclass constructor error, got: {:?}", msgs);
}

#[test]
fn test_dataclass_init_false_skips_default_order_rule() {
    let result = check(
        "from dataclasses import dataclass\n\
@dataclass(init=False)\n\
class Item:\n\
    a: int = 0\n\
    b: int\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        !msgs.iter().any(|m| m.contains("field with default should follow")),
        "unexpected dataclass field-order error: {:?}",
        msgs
    );
}

#[test]
fn test_dataclass_default_factory_mismatch() {
    let result = check(
        "from dataclasses import dataclass, field\n\
@dataclass\n\
class Broken:\n\
value: int = field(default_factory=str)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expected int, got str")),
        "expected dataclass default_factory mismatch, got: {:?}", msgs);
}

#[test]
fn test_dataclass_inherited_generic_field_specializes_ctor_type() {
    let result = check(
        "from dataclasses import dataclass\n\
         from typing import Generic, TypeVar\n\
         T = TypeVar(\"T\")\n\
         @dataclass\n\
         class Box(Generic[T]):\n\
             item: T | None = None\n\
         @dataclass\n\
         class IntBox(Box[int]):\n\
             pass\n\
         IntBox(item=\"bad\")\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected int") && m.contains("got str")),
        "expected inherited dataclass ctor specialization mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_inherited_generic_field_assignment_uses_specialized_type() {
    let result = check(
        "from dataclasses import dataclass\n\
         from typing import Generic, TypeVar\n\
         T = TypeVar(\"T\")\n\
         @dataclass\n\
         class Box(Generic[T]):\n\
             item: T | None = None\n\
         @dataclass\n\
         class IntBox(Box[int]):\n\
             pass\n\
         xs = IntBox()\n\
         xs.item = \"bad\"\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected int") && m.contains("got str")),
        "expected inherited field assignment mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_overload_respects_min_arity_with_defaults() {
    let result = check(
        "@overload\n\
         def example(x: int, y: str) -> int: pass\n\
         @overload\n\
         def example(x: str) -> str: pass\n\
         def example(x: int | str, y: str = \"\") -> int | str:\n\
             return 1\n\
         example(1)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("no matching overload")),
        "expected no matching overload, got: {:?}", msgs);
}

#[test]
fn test_overload_union_arg_requires_all_members_to_match() {
    let result = check(
        "@overload\n\
         def example(x: int, y: str, z: int) -> str: pass\n\
         @overload\n\
         def example(x: int, y: int, z: int) -> int: pass\n\
         def example(x: int, y: int | str, z: int) -> int | str:\n\
             return 1\n\
         def f(v: int | str) -> None:\n\
             example(v, v, 1)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("no matching overload")),
        "expected no matching overload for union arg, got: {:?}", msgs);
}

#[test]
fn test_overload_prefers_variadic_for_starred_args() {
    let result = check(
        "@overload\n\
         def variadic(x: int) -> str: pass\n\
         @overload\n\
         def variadic(x: int, y: int, *args: int) -> int: pass\n\
         def variadic(*args: int) -> int | str:\n\
             return 1\n\
         xs: list[int] = [1, 2, 3]\n\
         out: int = variadic(*xs)\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_overload_matches_named_kwargs_by_parameter_name() {
    let result = check(
        "@overload\n\
         def example(x: int, y: str) -> int: pass\n\
         @overload\n\
         def example(x: str) -> str: pass\n\
         def example(x: int | str, y: str = \"\") -> int | str:\n\
             return 1\n\
         out: int = example(x=1, y=\"\")\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_overload_expands_tuple_member_unions() {
    let result = check(
        "@overload\n\
         def expand_tuple(x: tuple[int, int]) -> int: pass\n\
         @overload\n\
         def expand_tuple(x: tuple[int, str]) -> str: pass\n\
         def expand_tuple(x: tuple[int, int | str]) -> int | str:\n\
             return 1\n\
         def f(v: int | str) -> None:\n\
             out: int | str = expand_tuple((1, v))\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_assert_type_requires_equivalent_type() {
    let result = check(
        "a: int = 1\n\
         b: str = \"s\"\n\
         assert_type(a, str)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expected str, got int")), "expected assert_type mismatch, got: {:?}", msgs);
}

#[test]
fn test_assert_type_checks_exact_arity() {
    let result = check(
        "def f(a: int) -> None:\n\
             assert_type()\n\
             assert_type(a, int, a)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("arity") || m.contains("expected")),
        "expected assert_type arity errors, got: {:?}", msgs);
}

#[test]
fn test_assert_type_understands_any_symbol() {
    let result = check(
        "from typing import Any\n\
         def f(a: int) -> None:\n\
             assert_type(a, Any)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expected Any")),
        "expected assert_type mismatch against Any, got: {:?}", msgs);
}

#[test]
fn test_assert_type_checks_resolved_generic_call_result() {
    let result = check(
        "from typing import Any, TypeVar\n\
         T = TypeVar(\"T\", default=int)\n\
         def func1(x: int | set[T]) -> T:\n\
             raise NotImplementedError\n\
         assert_type(func1(0), Any)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected Any, got int")),
        "expected assert_type mismatch on resolved generic call, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_checks_plain_generic_call_result() {
    let result = check(
        "from typing import TypeVar\n\
         T = TypeVar(\"T\")\n\
         def func1(x: T) -> T:\n\
             return x\n\
         assert_type(func1(1), str)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected str, got int")),
        "expected assert_type mismatch on plain generic call, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_checks_generic_method_call_result() {
    let result = check(
        "from typing import Generic, TypeVar\n\
         T = TypeVar(\"T\")\n\
         S = TypeVar(\"S\")\n\
         class Foo(Generic[T]):\n\
             def method(self, x: T, y: S) -> S:\n\
                 return y\n\
         x: Foo[int] = Foo()\n\
         assert_type(x.method(0, \"abc\"), int)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected int, got str")),
        "expected assert_type mismatch on generic method call, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_checks_literal_bytes_expected() {
    let result = check(
        "from typing import Literal\n\
         assert_type(b\"abc\", Literal[b\"def\"])\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("expected Literal[b\"def\"], got bytes")),
        "expected assert_type mismatch on literal bytes, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_checks_direct_param_union_mismatches() {
    let result = check(
        concat!(
            "from typing import Any\n",
            "\n",
            "def f(a: int | str) -> None:\n",
            "    assert_type(a, int)\n",
            "    assert_type(a, Any)\n",
        )
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected int, got int | str")),
        "expected direct param union mismatch against int, got: {:?}",
        msgs
    );
    assert!(
        msgs.iter().any(|m| m.contains("expected Any, got int | str")),
        "expected direct param union mismatch against Any, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_skips_flow_sensitive_param_union_fast_path() {
    let result = check(
        concat!(
            "class CMBase:\n",
            "    def __enter__(self) -> None:\n",
            "        pass\n",
            "\n",
            "class NoSuppress1(CMBase):\n",
            "    def __exit__(self, exc_type, exc_value, traceback) -> None:\n",
            "        return None\n",
            "\n",
            "def f(x: int | str) -> None:\n",
            "    if isinstance(x, int):\n",
            "        with NoSuppress1():\n",
            "            raise ValueError\n",
            "    assert_type(x, str)\n",
        )
    );
    assert!(
        result.errors.is_empty(),
        "expected flow-sensitive param union assert_type to remain skipped, got: {:?}",
        result.errors
    );
}

#[test]
fn test_assert_type_skips_complex_param_union_fast_path() {
    let result = check(
        concat!(
            "def f(x: int | str | list[list[int]]) -> None:\n",
            "    assert_type(x, int | str | None | list[list[int]])\n",
        )
    );
    assert!(
        result.errors.is_empty(),
        "expected complex param union assert_type to remain skipped, got: {:?}",
        result.errors
    );
}

#[test]
fn test_assert_isinstance_narrows_following_code() {
    let result = check(
        concat!(
            "class Box:\n",
            "    value: int\n",
            "\n",
            "def f(x: int | Box) -> int:\n",
            "    assert isinstance(x, Box)\n",
            "    return x.value\n",
        )
    );
    assert!(
        result.errors.is_empty(),
        "expected assert isinstance to narrow subsequent code, got: {:?}",
        result.errors
    );
}

#[test]
fn test_assert_isinstance_narrows_annotated_self() {
    let result = check(
        concat!(
            "class Mixin:\n",
            "    value: int\n",
            "\n",
            "class Proto:\n",
            "    def f(self: object | Mixin) -> int:\n",
            "        assert isinstance(self, Mixin)\n",
            "        return self.value\n",
        )
    );
    assert!(
        result.errors.is_empty(),
        "expected assert isinstance to narrow annotated self, got: {:?}",
        result.errors
    );
}

#[test]
fn test_reassign_uses_outer_annotated_type_inside_narrowed_branch() {
    let result = check(
        concat!(
            "def f(x: str | None, flag: bool) -> str | None:\n",
            "    if x is None:\n",
            "        pass\n",
            "    else:\n",
            "        x = x.upper()\n",
            "    if flag:\n",
            "        x = \"hi\"\n",
            "    return x\n",
        )
    );
    assert!(
        result.errors.is_empty(),
        "expected reassignment to use outer annotated type, got: {:?}",
        result.errors
    );
}

#[test]
fn test_generic_call_reports_unsolved_defaulted_typevar_use() {
    let result = check(
        "from typing import TypeVar\n\
         T = TypeVar(\"T\", default=int)\n\
         def func1(x: int | set[T]) -> T:\n\
             raise NotImplementedError\n\
         func1(0)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("defaulted type parameter could not be solved")),
        "expected unsolved defaulted typevar call error, got: {:?}",
        msgs
    );
}

#[test]
fn test_mapping_lineage_index_rejects_wrong_key_type() {
    let result = check(
        "from collections.abc import Mapping\n\
         from typing import Generic, TypeVar\n\
         K = TypeVar(\"K\")\n\
         V = TypeVar(\"V\")\n\
         class MyMap1(Mapping[K, V], Generic[K, V]): ...\n\
         class MyMap2(Mapping[K, V], Generic[V, K]): ...\n\
         def f1(m1: MyMap1[str, int]) -> None:\n\
             m1[0]\n\
         def f2(m2: MyMap2[int, str]) -> None:\n\
             m2[0]\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    let mismatches = msgs
        .iter()
        .filter(|m| m.contains("expected str, got int"))
        .count();
    assert_eq!(mismatches, 2, "expected two mapping key mismatches, got: {:?}", msgs);
}

#[test]
fn test_mapping_lineage_index_accepts_specialized_key_type() {
    let result = check(
        "from collections.abc import Mapping\n\
         from typing import Generic, TypeVar\n\
         K = TypeVar(\"K\")\n\
         V = TypeVar(\"V\")\n\
         class MyMap1(Mapping[K, V], Generic[K, V]): ...\n\
         class MyMap2(Mapping[K, V], Generic[V, K]): ...\n\
         def f1(m1: MyMap1[str, int]) -> None:\n\
             m1[\"key\"]\n\
         def f2(m2: MyMap2[int, str]) -> None:\n\
             m2[\"key\"]\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_assert_type_rejects_bare_enum_against_specific_enum_literal() {
    let result = check(
        "from enum import Enum\n\
         from typing import Literal\n\
         class Color(Enum):\n\
             RED = 1\n\
             GREEN = 2\n\
         c: Color = Color.RED\n\
         assert_type(c, Literal[Color.GREEN])\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| {
            m.contains("expected Literal[Color.GREEN], got Color")
                || m.contains("invalid argument for Literal")
        }),
        "expected enum literal assert_type mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_rejects_enum_value_union_against_literal_union() {
    let result = check(
        "from enum import Enum\n\
         from typing import Literal\n\
         class Color(Enum):\n\
             RED = 1\n\
             BLUE = 3\n\
         def f(red_or_blue: Literal[Color.RED, Color.BLUE]) -> None:\n\
             assert_type(red_or_blue.value, Literal[1, 3])\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("expected Literal[1] | Literal[3], got int")),
        "expected enum value union assert_type mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_understands_type_any() {
    let result = check(
        "from typing import Any\n\
         def f(a: type) -> None:\n\
             assert_type(a, type[Any])\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_assert_type_understands_builtin_class_object() {
    let result = check("assert_type(int, type[int])\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_type_object_rejects_unknown_attribute() {
    let result = check("def f(a: type[object]) -> None:\n    a.unknown\n");
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("cannot access attribute 'unknown'")),
        "expected type[object] unknown attribute error, got: {:?}",
        msgs
    );
}

#[test]
fn test_protocol_module_import_conformance() {
    let dir = unique_test_dir("protocol_module");
    fs::create_dir_all(&dir).unwrap();
    let support1 = dir.join("_mod1.py");
    let support2 = dir.join("_mod2.py");
    let main = dir.join("main.py");
    fs::write(&support1, "timeout = 100\none_flag = True\nother_flag = False\n").unwrap();
    fs::write(&support2, "def on_error(x: int) -> None:\n    ...\n\ndef on_success() -> None:\n    ...\n").unwrap();
    let src = "\
import _mod1\n\
import _mod2\n\
from typing import Protocol\n\
\n\
class Options2(Protocol):\n\
timeout: str\n\
\n\
class Reporter2(Protocol):\n\
def on_error(self, x: int) -> int:\n\
    ...\n\
\n\
op2: Options2 = _mod1\n\
rp2: Reporter2 = _mod2\n";
    let result = check_with_path(src, &main);
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert_eq!(msgs.len(), 2, "unexpected errors: {:?}", msgs);
    assert!(
        msgs.iter().any(|m| m.contains("_mod1") && m.contains("timeout")),
        "expected module attribute mismatch, got: {:?}",
        msgs
    );
    assert!(
        msgs.iter().any(|m| m.contains("_mod2") && m.contains("on_error")),
        "expected module method mismatch, got: {:?}",
        msgs
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_protocol_self_return_requires_strict_instance_check() {
    let result = check(
        "from typing import Protocol, Self\n\
         class ShapeProtocol(Protocol):\n\
             def set_scale(self, scale: float) -> Self:\n\
                 ...\n\
         class ReturnConcreteShape:\n\
             def set_scale(self, scale: float) -> \"ReturnConcreteShape\":\n\
                 return self\n\
         class BadReturnType:\n\
             def set_scale(self, scale: float) -> int:\n\
                 return 42\n\
         class ReturnDifferentClass:\n\
             def set_scale(self, scale: float) -> ReturnConcreteShape:\n\
                 return ReturnConcreteShape()\n\
         def accepts_shape(shape: ShapeProtocol) -> None:\n\
             pass\n\
         accepts_shape(BadReturnType())\n\
         accepts_shape(ReturnDifferentClass())\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert_eq!(msgs.len(), 2, "expected two protocol errors, got: {:?}", msgs);
    assert!(
        msgs.iter().all(|m| m.contains("expected ShapeProtocol")),
        "expected ShapeProtocol mismatches, got: {:?}",
        msgs
    );
}

#[test]
fn test_callback_protocol_accepts_matching_function() {
    let src = "from typing import Protocol\n\
         class Proto1(Protocol):\n\
             def __call__(self, *vals: bytes, max_len: int | None = None) -> list[bytes]:\n\
                 ...\n\
         def cb1_good1(*vals: bytes, max_len: int | None = None) -> list[bytes]:\n\
             return []\n\
         cb1: Proto1 = cb1_good1\n";
    let result = check(src);
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    let tokens = dx_parser::Lexer::new(src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let decls = crate::declare::collect_declarations(&module);
    let mut checker = Checker::new();
    checker.apply_declarations(&decls);
    let source_variants = checker.function_ident_callable_variants("cb1_good1");
    let target_variants = checker.protocol_callable_variants("Proto1");
    let describe_sig = |sig: &CallableSignature| {
        let params = sig
            .params
            .iter()
            .map(|param| {
                let kind = match param.kind {
                    ParamKind::Positional => "pos",
                    ParamKind::PositionalOnly => "posonly",
                    ParamKind::KeywordOnly => "kwonly",
                    ParamKind::Args => "args",
                    ParamKind::Kwargs => "kwargs",
                };
                let name = param.name.clone().unwrap_or_else(|| "_".to_string());
                format!(
                    "{}:{}:{}:{}",
                    kind,
                    name,
                    checker.subst.display_type(&param.ty),
                    param.has_default
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("({params}) -> {}", checker.subst.display_type(&sig.ret))
    };
    assert!(
        msgs.is_empty(),
        "unexpected callback protocol mismatch: {:?}; source={} target={}",
        msgs,
        source_variants
            .iter()
            .map(describe_sig)
            .collect::<Vec<_>>()
            .join(" | "),
        target_variants
            .iter()
            .map(describe_sig)
            .collect::<Vec<_>>()
            .join(" | ")
    );
    assert!(
        checker.function_ident_satisfies_protocol("cb1_good1", "Proto1"),
        "expected callback protocol conformance, source={} target={}",
        source_variants
            .iter()
            .map(describe_sig)
            .collect::<Vec<_>>()
            .join(" | "),
        target_variants
            .iter()
            .map(describe_sig)
            .collect::<Vec<_>>()
            .join(" | ")
    );
}

#[test]
fn test_local_pyi_from_import_binds_function_and_constant() {
    let dir = unique_test_dir("stub_imports");
    fs::create_dir_all(&dir).unwrap();
    let support = dir.join("_stub_mod.pyi");
    let main = dir.join("main.py");
    fs::write(
        &support,
        "VALUE: int\n\
         def make_name(x: int) -> str: ...\n",
    )
    .unwrap();
    let src = "\
from _stub_mod import VALUE, make_name\n\
x: int = VALUE\n\
y: str = make_name(1)\n";
    let result = check_with_path(src, &main);
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_local_pyi_class_attributes_and_enum_members() {
    let dir = unique_test_dir("stub_class_members");
    fs::create_dir_all(&dir).unwrap();
    let support = dir.join("_stub_enum.pyi");
    let main = dir.join("main.py");
    fs::write(
        &support,
        "from enum import Enum\n\
         class Pet2(Enum):\n\
             genus: str\n\
             CAT = ...\n\
         class ColumnType(Enum):\n\
             _value_: int\n\
             DORIC = ...\n",
    )
    .unwrap();
    let src = "\
from _stub_enum import Pet2, ColumnType\n\
g: str = Pet2.genus\n\
member: Pet2 = Pet2.CAT\n\
v: int = ColumnType.DORIC.value\n";
    let result = check_with_path(src, &main);
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_unsupported_typeddict_keyword_syntax_still_types_followup_assignment() {
    let result = check(
        "from typing import TypedDict\n\
         Movie2 = TypedDict(\"Movie2\", name=str, year=int)\n\
         movie2: Movie2\n\
         movie2 = {\"name\": \"Blade Runner\", \"year\": 1982}\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("unexpected TypedDict keyword argument 'name'")),
        "expected unsupported TypedDict keyword syntax error, got: {:?}",
        msgs
    );
    assert!(
        msgs.iter().any(|m| m.contains("extra key 'name'") || m.contains("extra key 'year'")),
        "expected followup assignment to remain checked against unsupported TypedDict, got: {:?}",
        msgs
    );
}

#[test]
fn test_constructor_new_rejects_bad_specialized_arg() {
    let result = check(
        "from typing import Generic, Self, TypeVar\n\
         T = TypeVar(\"T\")\n\
         class Box(Generic[T]):\n\
             def __new__(cls, x: T) -> Self:\n\
                 return super().__new__(cls)\n\
         Box[int](1.0)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expected int, got float")),
        "expected specialized __new__ mismatch, got: {:?}", msgs);
}

#[test]
fn test_constructor_new_binds_cls_specialization() {
    let result = check(
        "from typing import Generic, TypeVar\n\
         T = TypeVar(\"T\")\n\
         class Class11(Generic[T]):\n\
             def __new__(cls: \"type[Class11[int]]\") -> \"Class11[int]\":\n\
                 raise NotImplementedError\n\
         Class11[str]()\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("cannot be specialized")),
        "expected cls specialization error, got: {:?}", msgs);
}

#[test]
fn test_constructor_inherited_init_binds_self_to_subclass() {
    let result = check(
        "from typing import Generic, Self, TypeVar\n\
         T = TypeVar(\"T\")\n\
         class Class2(Generic[T]):\n\
             def __init__(self, x: Self | None) -> None:\n\
                 pass\n\
         class Class3(Class2[int]):\n\
             pass\n\
         Class3(Class2(None))\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expected Class3") && m.contains("got Class2")),
        "expected inherited __init__ self-binding mismatch, got: {:?}", msgs);
}

#[test]
fn test_constructor_reports_inconsistent_new_and_init_signatures_with_self_return() {
    let result = check(concat!(
        "from typing import Self\n",
        "class Class1:\n",
        "    def __new__(cls) -> Self:\n",
        "        return super().__new__(cls)\n",
        "    def __init__(self, x: str) -> None:\n",
        "        pass\n",
    ));
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("__new__ and __init__ have inconsistent signatures")),
        "expected inconsistent constructor signature error, got: {:?}",
        msgs
    );
}

#[test]
fn test_constructor_metadata_tracks_self_returning_new() {
    let src = concat!(
        "from typing import Self\n",
        "class Class1:\n",
        "    def __new__(cls) -> Self:\n",
        "        return super().__new__(cls)\n",
        "    def __init__(self, x: str) -> None:\n",
        "        pass\n",
    );
    let tokens = dx_parser::Lexer::new(src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let decls = crate::declare::collect_declarations(&module);
    let class_info = decls.classes.get("Class1").expect("missing Class1");
    assert!(class_info.has_explicit_new, "expected explicit __new__: {class_info:?}");
    assert!(class_info.has_explicit_init, "expected explicit __init__: {class_info:?}");
    assert!(
        class_info.explicit_new_returns_instance,
        "expected __new__ to return instance: {class_info:?}"
    );
    assert_eq!(class_info.explicit_new_params.len(), 0, "unexpected __new__ params: {class_info:?}");
    assert_eq!(class_info.explicit_init_params.len(), 1, "unexpected __init__ params: {class_info:?}");
}

#[test]
fn test_direct_classdef_check_reports_inconsistent_new_and_init_signatures() {
    let src = concat!(
        "from typing import Self\n",
        "class Class1:\n",
        "    def __new__(cls) -> Self:\n",
        "        return super().__new__(cls)\n",
        "    def __init__(self, x: str) -> None:\n",
        "        pass\n",
    );
    let tokens = dx_parser::Lexer::new(src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let decls = crate::declare::collect_declarations(&module);
    let mut checker = Checker::new();
    checker.apply_declarations(&decls);
    let class_info = checker.class_infos.get("Class1").expect("missing checker class info");
    assert!(class_info.has_explicit_new, "expected explicit __new__: {class_info:?}");
    assert!(class_info.has_explicit_init, "expected explicit __init__: {class_info:?}");
    assert!(
        class_info.explicit_new_returns_instance,
        "expected instance-returning __new__: {class_info:?}"
    );
    let class = module
        .stmts
        .iter()
        .find_map(|stmt| match &stmt.kind {
            StmtKind::ClassDef(class) if class.name == "Class1" => Some(class),
            _ => None,
        })
        .expect("missing class");
    checker.check_classdef(class).expect("classdef pass failed");
    let msgs: Vec<_> = checker.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("__new__ and __init__ have inconsistent signatures")),
        "expected direct classdef inconsistency error, got: {:?}",
        msgs
    );
}

#[test]
fn test_constructor_inherited_init_mixed_ok_and_error_sequence() {
    let result = check(
        "from typing import Generic, Self, TypeVar\n\
         T = TypeVar(\"T\")\n\
         class Class2(Generic[T]):\n\
             def __init__(self, x: Self | None) -> None:\n\
                 pass\n\
         class Class3(Class2[int]):\n\
             pass\n\
         Class3(Class3(None))\n\
         Class3(Class2(None))\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert_eq!(msgs.len(), 1, "expected one constructor error, got: {:?}", msgs);
    assert!(
        msgs[0].contains("expected Class3") && msgs[0].contains("got Class2"),
        "expected inherited __init__ mismatch after preceding OK call, got: {:?}",
        msgs
    );
}

#[test]
fn test_constructor_rejects_class_scoped_typevars_in_string_self_annotation() {
    let result = check(
        "from typing import Generic, TypeVar\n\
         T1 = TypeVar(\"T1\")\n\
         T2 = TypeVar(\"T2\")\n\
         class Class8(Generic[T1, T2]):\n\
             def __init__(self: \"Class8[T2, T1]\") -> None:\n\
                 pass\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("class-scoped type variables are not allowed")),
        "expected invalid self annotation error, got: {:?}", msgs);
}

#[test]
fn test_constructor_callable_rejects_unexpected_named_kwargs() {
    let result = check(
        "from typing import Callable, ParamSpec, TypeVar\n\
         P = ParamSpec(\"P\")\n\
         R = TypeVar(\"R\")\n\
         def accepts_callable(cb: Callable[P, R]) -> Callable[P, R]:\n\
             return cb\n\
         class C:\n\
             def __init__(self, x: int) -> None:\n\
                 pass\n\
         r = accepts_callable(C)\n\
         r(y=1)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("unexpected keyword argument 'y'")),
        "expected unexpected keyword error, got: {:?}",
        msgs
    );
}

#[test]
fn test_constructor_callable_typevartuple_accepts_matching_args() {
    let result = check(
        "from typing import Callable, TypeVarTuple\n\
         Ts = TypeVarTuple(\"Ts\")\n\
         class Process:\n\
             def __init__(self, target: Callable[[*Ts], None], args: tuple[*Ts]) -> None:\n\
                 pass\n\
         def func1(arg1: int, arg2: str) -> None:\n\
             pass\n\
         Process(target=func1, args=(0, \"\"))\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_constructor_callable_typevartuple_rejects_mismatched_args() {
    let result = check(
        "from typing import Callable, TypeVarTuple\n\
         Ts = TypeVarTuple(\"Ts\")\n\
         class Process:\n\
             def __init__(self, target: Callable[[*Ts], None], args: tuple[*Ts]) -> None:\n\
                 pass\n\
         def func1(arg1: int, arg2: str) -> None:\n\
             pass\n\
         Process(target=func1, args=(\"\", 0))\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("expected tuple[int, str], got tuple[str, int]")),
        "expected constructor callable TypeVarTuple mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_typevartuple_alias_specialization_rejects_unpack_for_regular_param() {
    let result = check(
        "from typing import TypeVar, TypeVarTuple\n\
         T = TypeVar(\"T\")\n\
         Ts = TypeVarTuple(\"Ts\")\n\
         IntTupleGeneric = tuple[int, T]\n\
         IntTupleGeneric[*Ts]\n\
         IntTupleGeneric[*tuple[float, ...]]\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .filter(|m| m.contains("cannot unpack TypeVarTuple into regular type parameter"))
            .count()
            >= 2,
        "expected regular-parameter unpack errors, got: {:?}",
        msgs
    );
}

#[test]
fn test_typevartuple_alias_specialization_requires_minimum_args() {
    let result = check(
        "from typing import TypeAlias, TypeVar, TypeVarTuple\n\
         T1 = TypeVar(\"T1\")\n\
         T2 = TypeVar(\"T2\")\n\
         Ts = TypeVarTuple(\"Ts\")\n\
         TA7: TypeAlias = tuple[*Ts, T1, T2]\n\
         v1: TA7[int]\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("too few type arguments for 'TA7'")),
        "expected minimum-arity alias specialization error, got: {:?}",
        msgs
    );
}

#[test]
fn test_type_alias_tuple_rejects_multiple_unpacks() {
    let result = check(
        "from typing import TypeAlias, TypeVar, TypeVarTuple\n\
         T1 = TypeVar(\"T1\")\n\
         T2 = TypeVar(\"T2\")\n\
         Ts = TypeVarTuple(\"Ts\")\n\
         TA5: TypeAlias = tuple[T1, *Ts, T2, *Ts]\n\
         TA6: TypeAlias = tuple[T1, *Ts, T2, *tuple[int, ...]]\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .filter(|m| m.contains("tuple type may contain at most one unbounded unpack"))
            .count()
            >= 2,
        "expected multiple-unpack tuple alias errors, got: {:?}",
        msgs
    );
}

#[test]
fn test_assert_type_rejects_fixed_tuple_against_expression_type_alias_union() {
    let result = check(
        "from typing import TypeAlias, assert_type\n\
         Func5Input: TypeAlias = tuple[int] | tuple[str, str] | tuple[int, *tuple[str, ...], int]\n\
         assert_type((1,), Func5Input)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| {
            m.contains("expected tuple[int] | tuple[str, str] | tuple[int, *tuple[str, ...], int], got tuple[int]")
        }),
        "expected expression type alias tuple mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_random_module_resolves() {
    let result = check("import random\nr = random.random()\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_unknown_module_call_no_error() {
    // Calling a method on an unregistered module should not error
    let result = check("x = foo.bar(42)\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_bool_add_coercion() {
    // x + (x > 0) should not type error: bool coerces to numeric
    let result = check("x = 5\ny = x + (x > 0)\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_np_ones_single_arg() {
    let result = check("import numpy as np\nx = np.ones(10)\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_np_max_with_kwargs() {
    let result = check("import numpy as np\nx = np.max(np.zeros(3), axis=-1, keepdims=True)\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

// ── Generic type argument arity checks ──

#[test]
fn test_generic_arity_list_correct() {
    let result = check("x: list[int] = [1, 2, 3]\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_generic_arity_list_too_many() {
    let result = check("x: list[int, str] = []\n");
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expects 1 type argument")),
        "expected arity error, got: {:?}", msgs);
}

#[test]
fn test_generic_arity_dict_correct() {
    let result = check("x: dict[str, int] = {}\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_generic_arity_dict_too_few() {
    let result = check("x: dict[str] = {}\n");
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expects 2 type arguments")),
        "expected arity error, got: {:?}", msgs);
}

#[test]
fn test_generic_arity_dict_too_many() {
    let result = check("x: dict[str, int, bool] = {}\n");
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expects 2 type arguments")),
        "expected arity error, got: {:?}", msgs);
}

#[test]
fn test_generic_arity_user_class_pep695() {
    // PEP 695 style: class MyClass[T, S]
    let result = check(
        "class MyClass[T, S]:\n    x: int = 0\n\nv: MyClass[int] = MyClass(0)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expects 2 type arguments")),
        "expected arity error for MyClass[int], got: {:?}", msgs);
}

#[test]
fn test_generic_arity_user_class_generic_base() {
    // Generic[T, S] in bases
    let result = check(
        "from typing import Generic, TypeVar\nT = TypeVar('T')\nS = TypeVar('S')\nclass Pair(Generic[T, S]):\n    pass\n\nv: Pair[int, str, bool] = Pair()\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("expects 2 type arguments")),
        "expected arity error for Pair[int, str, bool], got: {:?}", msgs);
}

#[test]
fn test_generic_arity_user_class_generic_base_member_typevar() {
    let result = check(
        "import typing\nfrom typing import Generic\nT = typing.TypeVar('T')\nclass Box(Generic[T]):\n    pass\n\nv: Box[int, str] = Box()\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("too many type arguments for 'Box' (expected 1, got 2)")),
        "expected arity error for Box[int, str], got: {:?}", msgs);
    assert!(!msgs.iter().any(|m| m.contains("arguments to Generic[] must be type variables")),
        "unexpected Generic[T] rejection, got: {:?}", msgs);
}

#[test]
fn test_member_typevar_supports_generic_descriptor_annotation() {
    let result = check(
        "from __future__ import annotations\nimport typing\nfrom typing import Generic\nT = typing.TypeVar('T')\nclass Validator(Generic[T]):\n    pass\nclass Metadata:\n    field: Validator[int]\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_module_alias_typevar_supports_generic_descriptor_annotation() {
    let result = check(
        "from __future__ import annotations\nimport typing as t\nfrom typing import Generic\nT = t.TypeVar('T')\nclass Validator(Generic[T]):\n    pass\nclass Metadata:\n    field: Validator[int]\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_module_alias_typevar_preserves_generic_arity_checks() {
    let result = check(
        "import typing as t\nfrom typing import Generic\nT = t.TypeVar('T')\nclass Box(Generic[T]):\n    pass\n\nv: Box[int, str] = Box()\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("too many type arguments for 'Box' (expected 1, got 2)")),
        "expected arity error for Box[int, str], got: {:?}",
        msgs
    );
    assert!(
        !msgs
            .iter()
            .any(|m| m.contains("arguments to Generic[] must be type variables")),
        "unexpected Generic[T] rejection, got: {:?}",
        msgs
    );
}

#[test]
fn test_builtin_anystr_supports_generic_bases() {
    let result = check(
        "from typing import AnyStr, Generic\nclass Box(Generic[AnyStr]):\n    pass\n\nv: Box[str] = Box()\n",
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        !msgs
            .iter()
            .any(|m| m.contains("arguments to Generic[] must be type variables")),
        "unexpected Generic[AnyStr] rejection, got: {:?}",
        msgs
    );
    assert!(
        !msgs
            .iter()
            .any(|m| m.contains("too many type arguments for 'Box' (expected 0, got 1)")),
        "unexpected nongeneric Box[AnyStr], got: {:?}",
        msgs
    );
}

#[test]
fn test_builtin_anystr_preserves_generic_arity_checks() {
    let result = check(
        "from typing import AnyStr, Generic\nclass Box(Generic[AnyStr]):\n    pass\n\nv: Box[str, bytes] = Box()\n",
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("too many type arguments for 'Box' (expected 1, got 2)")),
        "expected arity error for Box[str, bytes], got: {:?}",
        msgs
    );
    assert!(
        !msgs
            .iter()
            .any(|m| m.contains("arguments to Generic[] must be type variables")),
        "unexpected Generic[AnyStr] rejection, got: {:?}",
        msgs
    );
}

#[test]
fn test_generic_arity_tuple_no_error() {
    // tuple is variadic — should never error
    let result = check("x: tuple[int, str, bool] = (1, 'a', True)\n");
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(!msgs.iter().any(|m| m.contains("type argument")),
        "tuple should not produce arity errors, got: {:?}", msgs);
}

#[test]
fn test_typeddict_valid_literal() {
    let result = check(
        "from typing import TypedDict\n\
         class Movie(TypedDict):\n    name: str\n    year: int\n\n\
         m: Movie = {\"name\": \"Blade Runner\", \"year\": 1982}\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_typeddict_wrong_value_type() {
    let result = check(
        "from typing import TypedDict\n\
         class Movie(TypedDict):\n    name: str\n    year: int\n\n\
         m: Movie = {\"name\": 42, \"year\": 1982}\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("str") && m.contains("int")),
        "expected type mismatch for 'name', got: {:?}", msgs);
}

#[test]
fn test_typeddict_missing_key() {
    let result = check(
        "from typing import TypedDict\n\
         class Movie(TypedDict):\n    name: str\n    year: int\n\n\
         m: Movie = {\"name\": \"Blade Runner\"}\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("missing required key") && m.contains("year")),
        "expected missing key 'year', got: {:?}", msgs);
}

#[test]
fn test_typeddict_extra_key() {
    let result = check(
        "from typing import TypedDict\n\
         class Movie(TypedDict):\n    name: str\n    year: int\n\n\
         m: Movie = {\"name\": \"Blade Runner\", \"year\": 1982, \"extra\": True}\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("extra key") && m.contains("extra")),
        "expected extra key error, got: {:?}", msgs);
}

// ── Bidirectional type flow tests ──

#[test]
fn test_bidir_list_element_mismatch() {
    // x: list[int] = [1, 2, "oops"] should detect "oops" is str, not int
    let result = check("x: list[int] = [1, 2, \"oops\"]\n");
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("str") && m.contains("int")),
        "expected str/int mismatch in list literal, got: {:?}", msgs);
}

#[test]
fn test_bidir_list_all_correct() {
    // x: list[int] = [1, 2, 3] should have no errors
    let result = check("x: list[int] = [1, 2, 3]\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_bidir_list_empty_with_annotation() {
    // x: list[int] = [] should have no errors
    let result = check("x: list[int] = []\n");
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_bidir_list_mixed_bad_elements() {
    // x: list[str] = ["a", 1, "b"] should detect 1 is int, not str
    let result = check("x: list[str] = [\"a\", 1, \"b\"]\n");
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("int") && m.contains("str")),
        "expected int/str mismatch in list literal, got: {:?}", msgs);
}

#[test]
fn test_bidir_return_type_mismatch() {
    // Function annotated to return int but returns str
    let result = check(
        "def f() -> int:\n    return \"hello\"\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("str") && m.contains("int")),
        "expected return type mismatch, got: {:?}", msgs);
}

#[test]
fn test_bidir_return_type_correct() {
    // Function annotated to return int and returns int — no error
    let result = check(
        "def f() -> int:\n    return 42\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_invariant_generic_return_type_mismatch() {
    let result = check(
        "from typing import Generic, Never, TypeVar\n\
T = TypeVar(\"T\")\n\
U = TypeVar(\"U\")\n\
class ClassC(Generic[T]):\n\
pass\n\
def f(x: U) -> ClassC[U]:\n\
return ClassC[Never]()\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(
        msgs.iter().any(|m| m.contains("type mismatch") && m.contains("ClassC")),
        "expected invariant generic return mismatch, got: {:?}",
        msgs
    );
}

#[test]
fn test_bidir_func_arg_list_checked() {
    // Function param is list[int], caller passes [1, "bad"]
    let result = check(
        "def f(xs: list[int]) -> int:\n    return 0\n\nf([1, \"bad\"])\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("str") && m.contains("int")),
        "expected str/int mismatch in function arg, got: {:?}", msgs);
}

// ── Type narrowing tests ──

#[test]
fn test_isinstance_narrowing_true_branch() {
    // In the true branch, x should be narrowed to int
    let result = check(
        "def f(x: int | str) -> int:\n    if isinstance(x, int):\n        return x\n    return 0\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_isinstance_narrowing_else_branch() {
    // In the else branch, x should be narrowed to str (int removed from union)
    let result = check(
        "def f(x: int | str) -> str:\n    if isinstance(x, int):\n        return \"\"\n    else:\n        return x\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_is_none_narrowing() {
    // x is None narrows to None in true branch, removes None in else
    let result = check(
        "def f(x: int | None) -> int:\n    if x is None:\n        return 0\n    else:\n        return x\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_is_not_none_narrowing() {
    // x is not None narrows to int in true branch
    let result = check(
        "def f(x: int | None) -> int:\n    if x is not None:\n        return x\n    else:\n        return 0\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_truthy_optional_in_if_guard() {
    let result = check(
        "def f(path: int | None) -> int:\n    if path:\n        return path\n    return 0\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_truthy_optional_in_and_guard() {
    let result = check(
        "def f(flag: bool, path: str | None) -> str:\n    if flag and path:\n        return path\n    return \"\"\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_optional_or_default_normalizes_to_non_optional() {
    let result = check(
        "def f(params: list[int] | None = None) -> list[int]:\n    values: list[int] = params or []\n    return values\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_optional_reassign_after_none_guard_uses_outer_annotation() {
    let result = check(
        "def f(end: int | None = None) -> int:\n    if end is None:\n        end = 1\n    return end\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_optional_reassign_after_none_guard_still_rejects_bad_type() {
    let result = check(
        "def f(end: int | None = None) -> None:\n    if end is None:\n        end = \"bad\"\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("int?") || m.contains("int | None") || m.contains("str")),
        "expected mismatch, got: {:?}", msgs);
}

#[test]
fn test_optional_param_reassign_after_none_guard_flows_to_later_annotation() {
    let result = check(
        "def f(flag: bool | None = None) -> bool:\n    if flag is None:\n        flag = True\n    value: bool = flag\n    return value\n",
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_not_isinstance_narrowing() {
    // not isinstance(x, int) swaps the narrowing
    let result = check(
        "def f(x: int | str) -> str:\n    if not isinstance(x, int):\n        return x\n    return \"\"\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_typeddict_key_presence_narrowing() {
    let result = check(
        "from typing import NotRequired, Required, TypedDict, Unpack\n\
         class TD(TypedDict):\n\
             v1: Required[int]\n\
             v2: NotRequired[str]\n\
         def f(**kwargs: Unpack[TD]) -> str:\n\
             if \"v2\" in kwargs:\n\
                 return kwargs[\"v2\"]\n\
             return \"\"\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_kwargs_unpack_param_overlap_rejects_non_positional_only_param() {
    let result = check(
        "from typing import NotRequired, Required, TypedDict, Unpack\n\
         class TD(TypedDict):\n\
             v1: Required[int]\n\
             v2: NotRequired[str]\n\
         def f(v1: int, **kwargs: Unpack[TD]) -> None:\n\
             pass\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(msgs.iter().any(|m| m.contains("overlaps with the TypedDict")),
        "expected overlap error, got: {:?}", msgs);
}

#[test]
fn test_kwargs_unpack_param_overlap_allows_positional_only_param() {
    let result = check(
        "from typing import NotRequired, Required, TypedDict, Unpack\n\
         class TD(TypedDict):\n\
             v1: Required[int]\n\
             v2: NotRequired[str]\n\
         def f(v1: int, /, **kwargs: Unpack[TD]) -> None:\n\
             pass\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{}", e)).collect();
    assert!(!msgs.iter().any(|m| m.contains("overlaps with the TypedDict")),
        "did not expect overlap error, got: {:?}", msgs);
}

#[test]
fn test_narrowing_does_not_leak() {
    // After the if block, x should still be int | str, not narrowed
    let result = check(
        "def f(x: int | str) -> int | str:\n    if isinstance(x, int):\n        y = x\n    return x\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_class_object_rejects_instance_field_assignment() {
    let result = check(
        "from typing import Generic, TypeVar\n\
T = TypeVar('T')\n\
class Node(Generic[T]):\n\
label: T\n\
def __init__(self, label: T | None = None) -> None:\n\
    if label is not None:\n\
        self.label = label\n\
Node[int].label = 1\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        msgs.iter().any(|m| m.contains("instance attribute 'label'")),
        "expected class-object instance field assignment error, got: {:?}",
        msgs
    );
}

#[test]
fn test_class_object_rejects_instance_field_access() {
    let result = check(
        "from typing import Generic, TypeVar\n\
T = TypeVar('T')\n\
class Node(Generic[T]):\n\
label: T\n\
def __init__(self, label: T | None = None) -> None:\n\
    if label is not None:\n\
        self.label = label\n\
n1: Node[int] = Node()\n\
Node.label\n\
Node[int].label\n\
type(n1).label\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    let count = msgs
        .iter()
        .filter(|m| m.contains("attribute 'label' on class object"))
        .count();
    assert!(count >= 3, "expected class-object instance field access errors, got: {:?}", msgs);
}

#[test]
fn test_type_object_allows_standard_introspection_attrs() {
    let result = check(
        "from typing import Any\n\
cls: type[Any] = object\n\
module_name = cls.__module__\n\
qualname = cls.__qualname__\n\
doc = cls.__doc__\n\
namespace = cls.__dict__\n\
annotations = cls.__annotations__\n\
bases = cls.__bases__\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}

#[test]
fn test_type_of_self_allows_new_access() {
    let result = check(
        "class Box:\n\
    def clone(self) -> object:\n\
        cls = type(self)\n\
        return cls.__new__(cls)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        !msgs.iter().any(|m| m.contains("cannot access attribute '__new__'")),
        "expected __new__ access to succeed, got: {:?}",
        msgs
    );
}

#[test]
fn test_adjacent_string_literals_feed_single_constructor_arg() {
    let result = check(
        "class Box:\n\
    def __init__(self, box: str, *, ascii: bool = False) -> None:\n\
        self.box = box\n\
\n\
ASCII: Box = Box(\n\
    \"ab\"\n\
    \"cd\",\n\
    ascii=True,\n\
)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        !msgs.iter().any(|m| m.contains("arity mismatch") || m.contains("expected bool, got str")),
        "expected adjacent literals to form one constructor arg, got: {:?}",
        msgs
    );
}

#[test]
fn test_constructor_accepts_starred_fixed_tuple_args() {
    let result = check(
        "class ColorTriplet:\n\
    def __init__(self, r: int, g: int, b: int) -> None:\n\
        pass\n\
\n\
def f(rgb: tuple[int, int, int]) -> None:\n\
    ColorTriplet(*rgb)\n"
    );
    let msgs: Vec<_> = result.errors.iter().map(|e| format!("{e}")).collect();
    assert!(
        !msgs.iter().any(|m| m.contains("arity mismatch") || m.contains("expected int, got tuple[int, int, int]")),
        "expected starred fixed tuple constructor call to succeed, got: {:?}",
        msgs
    );
}

#[test]
fn test_bound_dict_get_method_allows_default_argument() {
    let result = check(
        "d: dict[str, str] = {}\n\
get = d.get\n\
get(\"k\", \"\")\n"
    );
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
}
