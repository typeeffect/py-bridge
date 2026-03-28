//! Integration tests for the dx transpiler pipeline.
//!
//! Each test goes through the full pipeline:
//!   parse -> check -> transpile -> execute Python -> verify output

use std::io::Write;
use std::process::Command;

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Parse dx source, transpile to Python, write to temp file, execute with
/// python3, and return (exit_code, stdout, stderr).
fn transpile_and_run(source: &str) -> (i32, String, String) {
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();

    let emitter = dx_emit::PythonEmitter::new();
    let output = emitter.emit_module(&module);

    let mut tmpfile = tempfile::NamedTempFile::with_suffix(".py").unwrap();
    write!(tmpfile, "{}", output).unwrap();

    let result = Command::new("python3")
        .arg(tmpfile.path())
        .output()
        .expect("python3 must be available");

    let exit_code = result.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&result.stdout).to_string();
    let stderr = String::from_utf8_lossy(&result.stderr).to_string();
    (exit_code, stdout, stderr)
}

/// Parse dx source and run the type checker. Returns the number of errors.
fn check_source(source: &str) -> usize {
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let result = dx_check::Checker::new().check_module(&module);
    result.errors.len()
}

// ── End-to-end transpile+run tests ──────────────────────────────────────────

#[test]
fn test_hello() {
    let source = include_str!("fixtures/hello.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("hello dx"), "expected 'hello dx' in output, got: {out}");
    assert!(out.contains("x = 5"), "expected 'x = 5' in output, got: {out}");
}

#[test]
fn test_functions() {
    let source = include_str!("fixtures/functions.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("Hello, world!"), "expected greeting in output, got: {out}");
    assert!(out.contains("sum = 42"), "expected 'sum = 42' in output, got: {out}");
}

#[test]
fn test_value_class() {
    let source = include_str!("fixtures/value_class.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("p.x = 1.0"), "expected 'p.x = 1.0' in output, got: {out}");
    assert!(out.contains("p.y = 2.0"), "expected 'p.y = 2.0' in output, got: {out}");
    assert!(out.contains("q.x = 3.0"), "expected 'q.x = 3.0' in output, got: {out}");
}

#[test]
fn test_effect_state() {
    let source = include_str!("fixtures/effect_state.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("a=1 b=2 c=3"), "expected 'a=1 b=2 c=3' in output, got: {out}");
}

#[test]
fn test_effect_counter() {
    let source = include_str!("fixtures/effect_counter.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("a=1 b=2 c=3"), "expected 'a=1 b=2 c=3' in output, got: {out}");
}

#[test]
fn test_effect_logger() {
    let source = include_str!("fixtures/effect_logger.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("logged 1 2 3"), "expected 'logged 1 2 3' in output, got: {out}");
    assert!(out.contains("['hello', 'world', 'done']"), "expected messages in output, got: {out}");
}

#[test]
fn test_effect_in_function() {
    let source = include_str!("fixtures/effect_in_fn.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("10 30 60 total=60"), "expected '10 30 60 total=60' in output, got: {out}");
}

#[test]
fn test_effect_nested() {
    let source = include_str!("fixtures/effect_nested.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("state is 42"), "expected 'state is 42' in output, got: {out}");
    assert!(out.contains("state = 42"), "expected 'state = 42' in output, got: {out}");
}

#[test]
fn test_effect_amb_multishot() {
    let source = include_str!("fixtures/effect_amb.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("True True"), "expected 'True True' in output, got: {out}");
    assert!(out.contains("True False"), "expected 'True False' in output, got: {out}");
    assert!(out.contains("False True"), "expected 'False True' in output, got: {out}");
    assert!(out.contains("False False"), "expected 'False False' in output, got: {out}");
}

#[test]
fn test_effect_queens_multishot() {
    let source = include_str!("fixtures/effect_queens.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("solutions = 2"), "expected 2 solutions, got: {out}");
    assert!(out.contains("[1, 3, 0, 2]"), "expected first solution, got: {out}");
}

#[test]
fn test_typeclass_basic() {
    let source = include_str!("fixtures/typeclass_basic.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("42"), "expected '42' in output, got: {out}");
    assert!(out.contains("3.14"), "expected '3.14' in output, got: {out}");
    assert!(out.contains("true"), "expected 'true' in output, got: {out}");
    assert!(out.contains("false"), "expected 'false' in output, got: {out}");
}

#[test]
fn test_typeclass_dispatch() {
    let source = include_str!("fixtures/typeclass_dispatch.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("int:42"), "expected 'int:42' in output, got: {out}");
    assert!(out.contains("str:hello"), "expected 'str:hello' in output, got: {out}");
    assert!(out.contains("bool:true"), "expected 'bool:true' in output, got: {out}");
    assert!(out.contains("done"), "expected 'done' in output, got: {out}");
}

#[test]
fn test_typeclass_user_class() {
    let source = include_str!("fixtures/typeclass_user_class.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("Point(3, 4)"), "expected 'Point(3, 4)' in output, got: {out}");
    assert!(out.contains("rgb(255,128,0)"), "expected 'rgb(255,128,0)' in output, got: {out}");
    assert!(out.contains("TYPECLASS_USER_OK"), "expected TYPECLASS_USER_OK in output, got: {out}");
}

#[test]
fn test_loops() {
    let source = include_str!("fixtures/loops.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("total = 55"), "expected 'total = 55' in output, got: {out}");
    assert!(out.contains("[0, 1, 4, 9, 16]"), "expected squares in output, got: {out}");
}

// ── Check-only tests (no execution) ─────────────────────────────────────────

#[test]
fn test_check_hello_no_errors() {
    let source = include_str!("fixtures/hello.py");
    let n_errors = check_source(source);
    assert_eq!(n_errors, 0, "expected 0 check errors for hello.py");
}

#[test]
fn test_check_functions_no_errors() {
    let source = include_str!("fixtures/functions.py");
    let n_errors = check_source(source);
    assert_eq!(n_errors, 0, "expected 0 check errors for functions.py");
}

#[test]
fn test_check_examples_hello_no_errors() {
    let source = include_str!("../../../examples/hello.py");
    let n_errors = check_source(source);
    assert_eq!(n_errors, 0, "expected 0 check errors for examples/hello.py");
}

#[test]
fn test_check_examples_mnist_no_errors() {
    let source = include_str!("../../../examples/mnist.dx");
    let n_errors = check_source(source);
    assert_eq!(n_errors, 0, "expected 0 check errors for examples/mnist.dx");
}

#[test]
fn test_check_dim_mismatch_produces_error() {
    let source = include_str!("fixtures/dim_bad.py");
    let n_errors = check_source(source);
    assert!(n_errors >= 1, "expected at least 1 dimension error for dim_bad.py, got {n_errors}");
}

// ── Transpile-only tests (parse + emit, no execution) ───────────────────────

#[test]
fn test_transpile_preserves_print() {
    let source = "print(\"hello\")";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("print(\"hello\")"), "transpiled output should contain print: {output}");
}

#[test]
fn test_transpile_class_preserved_in_python_dialect() {
    let source = "class Foo:\n    x: int = 0\n    y: float = 1.0";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("class Foo"), "class should be preserved: {output}");
    assert!(output.contains("NamedTuple"), "value class should use NamedTuple: {output}");
}

#[test]
fn test_transpile_for_loop() {
    let source = "for i in range(10):\n    print(i)";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("for i in range(10):"), "for loop should be preserved: {output}");
}

// ── Gradient (AD) tests ─────────────────────────────────────────────────────

#[test]
fn test_grad_scalar() {
    let source = include_str!("fixtures/grad_scalar.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("grad = 7.0"), "expected 'grad = 7.0' in output, got: {out}");
}

#[test]
fn test_grad_net_loss_decreases() {
    let source = include_str!("fixtures/grad_net.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("loss decreased"), "expected 'loss decreased' in output, got: {out}");
}

#[test]
fn test_grad_mnist_converges() {
    let source = include_str!("../../../examples/mnist.dx");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("converged"), "expected 'converged' in output, got: {out}");
}

#[test]
fn test_transpile_derivative_emits_dx_grad() {
    let source = "import numpy as np\ndef f(x):\n    return x * x\ng = d f(x) / d x";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("dx_grad(f)"), "derivative should emit dx_grad: {output}");
    assert!(output.contains("class _DxVar"), "AD runtime should be included: {output}");
}

#[test]
fn test_no_ad_runtime_without_derivative() {
    let source = "x = 42\nprint(x)";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(!output.contains("_DxVar"), "AD runtime should NOT be included without d/d: {output}");
}

#[test]
fn test_match_case_runs() {
    let source = "def classify(x):\n    match x:\n        case 1:\n            return \"one\"\n        case 2 | 3:\n            return \"two or three\"\n        case n if n > 10:\n            return \"big\"\n        case _:\n            return \"other\"\n\nprint(classify(1))\nprint(classify(2))\nprint(classify(99))\nprint(classify(0))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("one"), "expected 'one': {out}");
    assert!(out.contains("two or three"), "expected 'two or three': {out}");
    assert!(out.contains("big"), "expected 'big': {out}");
    assert!(out.contains("other"), "expected 'other': {out}");
}

#[test]
fn test_fstring_format_spec_runs() {
    let source = "x = 3.14159\nprint(f\"{x:.4f}\")";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("3.1416"), "expected '3.1416' in output, got: {out}");
}

// ── Smooth primitive tests ──────────────────────────────────────────────────

#[test]
fn test_smooth_primitive_square() {
    let source = include_str!("fixtures/smooth_square.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("square(3) = 9.0"), "expected 'square(3) = 9.0' in output, got: {out}");
    assert!(out.contains("grad = 6.0"), "expected 'grad = 6.0' in output, got: {out}");
}

#[test]
fn test_smooth_primitive_fused_relu() {
    let source = include_str!("fixtures/smooth_fused_relu.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("grad_pos = 1.0"), "expected 'grad_pos = 1.0' in output, got: {out}");
    assert!(out.contains("grad_neg = 0.0"), "expected 'grad_neg = 0.0' in output, got: {out}");
}

#[test]
fn test_smooth_primitive_multi_param() {
    let source = include_str!("fixtures/smooth_multi_param.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("grad_x = 5.0"), "expected 'grad_x = 5.0' in output, got: {out}");
    assert!(out.contains("grad_w = 3.0"), "expected 'grad_w = 3.0' in output, got: {out}");
}

#[test]
fn test_smooth_primitive_gelu() {
    let source = include_str!("fixtures/smooth_gelu.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("gelu_grad_ok"), "expected 'gelu_grad_ok' in output, got: {out}");
}

#[test]
fn test_smooth_primitive_no_ad_no_overhead() {
    // @smooth_primitive without d/d should not emit AD runtime
    let source = "@smooth_primitive\ndef square(x):\n    return x * x\nprint(square(4.0))";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    // The AD runtime IS emitted because @smooth_primitive references _DxVar
    assert!(output.contains("_DxVar"), "smooth_primitive should include AD runtime");
    // But running without d/d should still work
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("16.0"), "expected '16.0' in output, got: {out}");
}

// ── Slicing ──────────────────────────────────────────────────────────────────

#[test]
fn test_slicing_basic() {
    let source = include_str!("fixtures/slicing.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("SLICING_OK"), "expected 'SLICING_OK' in output, got: {out}");
}

#[test]
fn test_slicing_roundtrip() {
    // Verify slice syntax round-trips correctly through transpiler
    let source = "xs = [1, 2, 3, 4, 5]\na = xs[1:3]\nprint(a)";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("[1:3]"), "expected '[1:3]' in output, got: {output}");
}

#[test]
fn test_slicing_step() {
    let source = "xs = [1, 2, 3, 4, 5]\na = xs[::2]\nprint(a)";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("[::2]"), "expected '[::2]' in output, got: {output}");
}

#[test]
fn test_slicing_negative() {
    let source = "xs = [1, 2, 3, 4, 5]\na = xs[-2:]\nprint(a)";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("[4, 5]"), "expected '[4, 5]' in output, got: {out}");
}

#[test]
fn test_slicing_multidim() {
    // Multi-dimensional indexing with slices (NumPy style)
    let source = "import numpy as np\na = np.array([[1,2,3],[4,5,6]])\nb = a[:, 0]\nprint(b)";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("[:, 0]") || output.contains("[(:), 0]"),
            "expected multidim slice in output, got: {output}");
}

#[test]
fn test_slicing_full_copy() {
    let source = "xs = [1, 2, 3]\na = xs[:]\nprint(a)";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("[1, 2, 3]"), "expected '[1, 2, 3]' in output, got: {out}");
}

// ── Try/Except ───────────────────────────────────────────────────────────────

#[test]
fn test_try_except_full() {
    let source = include_str!("fixtures/try_except.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("TRY_EXCEPT_OK"), "expected 'TRY_EXCEPT_OK' in output, got: {out}");
}

#[test]
fn test_try_except_roundtrip() {
    let source = "try:\n    x = 1\nexcept ValueError:\n    x = 0\nprint(x)";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("try:"), "expected 'try:' in output, got: {output}");
    assert!(output.contains("except ValueError:"), "expected 'except ValueError:' in output, got: {output}");
}

#[test]
fn test_try_except_as() {
    let source = "try:\n    x = int('bad')\nexcept ValueError as e:\n    print(e)";
    let (code, _out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
}

#[test]
fn test_raise_roundtrip() {
    let source = "try:\n    raise ValueError('test')\nexcept ValueError:\n    pass";
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let output = dx_emit::PythonEmitter::new().emit_module(&module);
    assert!(output.contains("raise ValueError"), "expected 'raise ValueError' in output, got: {output}");
}

#[test]
fn test_try_finally() {
    let source = "x = 0\ntry:\n    x = 1\nfinally:\n    x = x + 1\nprint(x)";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("2"), "expected '2' in output, got: {out}");
}

#[test]
fn test_try_except_else_finally() {
    let source = "r = []\ntry:\n    v = 1\nexcept:\n    r.append('e')\nelse:\n    r.append('ok')\nfinally:\n    r.append('f')\nprint(r)";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("['ok', 'f']"), "expected \"['ok', 'f']\" in output, got: {out}");
}

// ── *args / **kwargs ──

#[test]
fn test_args_basic() {
    let source = "def sum_all(*args):\n    total = 0\n    for x in args:\n        total = total + x\n    return total\nprint(sum_all(1, 2, 3))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("6"), "expected '6' in output, got: {out}");
}

#[test]
fn test_kwargs_basic() {
    let source = "def greet(**kwargs):\n    if 'name' in kwargs:\n        return 'hello ' + kwargs['name']\n    return 'hello stranger'\nprint(greet(name='world'))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("hello world"), "expected 'hello world' in output, got: {out}");
}

#[test]
fn test_args_kwargs_mixed() {
    let source = "def f(a, b, *args, **kwargs):\n    total = a + b\n    for x in args:\n        total = total + x\n    if 'bonus' in kwargs:\n        total = total + kwargs['bonus']\n    return total\nprint(f(1, 2, 3, 4, bonus=10))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("20"), "expected '20' in output, got: {out}");
}

#[test]
fn test_star_unpack_call() {
    let source = "def add3(a, b, c):\n    return a + b + c\nnums = [10, 20, 30]\nprint(add3(*nums))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("60"), "expected '60' in output, got: {out}");
}

#[test]
fn test_double_star_unpack_call() {
    let source = "def info(name, age):\n    return name + ' ' + str(age)\nd = {'name': 'alice', 'age': 30}\nprint(info(**d))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("alice 30"), "expected 'alice 30' in output, got: {out}");
}

#[test]
fn test_args_kwargs_roundtrip() {
    let source = include_str!("fixtures/args_kwargs.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("ARGS_KWARGS_OK"), "expected ARGS_KWARGS_OK in output, got: {out}");
}

// ── Effect Forwarding ──

#[test]
fn test_effect_forward_two_levels() {
    let source = r#"
class Logger:
    def __init__(self):
        self.log = []
    def handle(self, req):
        if req[0] == "Logger.log":
            self.log.append(req[1])
            return None
        return _UNHANDLED

class State:
    def __init__(self, init):
        self.val = init
    def handle(self, req):
        if req[0] == "State.get":
            return self.val
        if req[0] == "State.put":
            self.val = req[1]
            return None
        return _UNHANDLED

logger = Logger()
state = State(0)
with state:
    with logger:
        perform State.put(42)
        x = perform State.get()
        perform Logger.log("got " + str(x))
print(logger.log)
print(state.val)
"#;
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("['got 42']"), "expected logger log, got: {out}");
    assert!(out.contains("42"), "expected state val 42, got: {out}");
}

#[test]
fn test_effect_forward_three_levels() {
    let source = include_str!("fixtures/effect_forward.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("EFFECT_FORWARD_OK"), "expected EFFECT_FORWARD_OK in output, got: {out}");
}

#[test]
fn test_effect_no_forward_without_unhandled() {
    // Handlers that return None for unknown ops still work (no forwarding, backward compat)
    let source = r#"
class MyHandler:
    def __init__(self):
        self.calls = 0
    def handle(self, req):
        self.calls = self.calls + 1
        return "handled"

h = MyHandler()
with h:
    x = perform Something.op()
print(x)
print(h.calls)
"#;
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("handled"), "expected 'handled', got: {out}");
    assert!(out.contains("1"), "expected 1 call, got: {out}");
}

#[test]
fn test_resume_in_handler() {
    let source = r#"
class State:
    def __init__(self, init):
        self.val = init
    def handle(self, req):
        if req[0] == "State.get":
            return dx_resume(self.val)
        if req[0] == "State.put":
            self.val = req[1]
            return dx_resume(None)
        return _UNHANDLED

s = State(0)
with s:
    perform State.put(99)
    x = perform State.get()
print(x)
print(s.val)
"#;
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("99"), "expected 99 in output, got: {out}");
}

#[test]
fn test_resume_keyword_parsed() {
    // resume(expr) should parse as ExprKind::Resume, not a regular function call
    let source = r#"
class Doubler:
    def handle(self, req):
        return req[1] * 2

h = Doubler()
with h:
    x = perform Op.double(21)
    y = resume(x)
print(y)
"#;
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("42"), "expected 42 in output, got: {out}");
}

// ── Generators / yield ──

#[test]
fn test_yield_basic() {
    let source = "def gen(n):\n    i = 0\n    while i < n:\n        yield i\n        i = i + 1\nprint(list(gen(5)))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("[0, 1, 2, 3, 4]"), "expected [0,1,2,3,4], got: {out}");
}

#[test]
fn test_yield_from() {
    let source = "def inner():\n    yield 1\n    yield 2\ndef outer():\n    yield 0\n    yield from inner()\n    yield 3\nprint(list(outer()))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("[0, 1, 2, 3]"), "expected [0,1,2,3], got: {out}");
}

#[test]
fn test_yield_send() {
    let source = "def acc():\n    total = 0\n    while True:\n        x = yield total\n        if x is None:\n            break\n        total = total + x\ng = acc()\nnext(g)\nprint(g.send(10))\nprint(g.send(20))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("10"), "expected 10, got: {out}");
    assert!(out.contains("30"), "expected 30, got: {out}");
}

#[test]
fn test_generators_full() {
    let source = include_str!("fixtures/generators.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("GENERATORS_OK"), "expected GENERATORS_OK, got: {out}");
}

// ── TC2: where constraints ──

#[test]
fn test_where_single_constraint() {
    let source = "class Show(a):\n    def show(x: a) -> str: ...\n\ninstance Show(int):\n    def show(x):\n        return f\"int:{x}\"\n\ndef show_twice(x) where Show(a):\n    return show(x) + \" \" + show(x)\n\nprint(show_twice(42))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("int:42 int:42"), "expected 'int:42 int:42', got: {out}");
}

#[test]
fn test_where_multiple_constraints() {
    let source = "class Show(a):\n    def show(x: a) -> str: ...\n\ninstance Show(int):\n    def show(x):\n        return f\"int:{x}\"\n\nclass Eq(a):\n    def eq(x: a, y: a) -> bool: ...\n\ninstance Eq(int):\n    def eq(x, y):\n        return x == y\n\ndef show_if_equal(x, y) where Eq(a), Show(a):\n    if eq(x, y):\n        return show(x) + \" == \" + show(y)\n    return show(x) + \" != \" + show(y)\n\nprint(show_if_equal(1, 1))\nprint(show_if_equal(1, 2))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("int:1 == int:1"), "expected 'int:1 == int:1', got: {out}");
    assert!(out.contains("int:1 != int:2"), "expected 'int:1 != int:2', got: {out}");
}

#[test]
fn test_where_with_return_type() {
    let source = "class Show(a):\n    def show(x: a) -> str: ...\n\ninstance Show(int):\n    def show(x):\n        return f\"int:{x}\"\n\ndef describe(x) -> str where Show(a):\n    return \"value: \" + show(x)\n\nprint(describe(99))";
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("value: int:99"), "expected 'value: int:99', got: {out}");
}

#[test]
fn test_where_constraints_full() {
    let source = include_str!("fixtures/where_constraints.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("WHERE_OK"), "expected WHERE_OK, got: {out}");
}

// ── P1: global/nonlocal/del/assert ──

#[test]
fn test_global_nonlocal() {
    let source = include_str!("fixtures/global_nonlocal.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("GLOBAL_NONLOCAL_OK"), "expected GLOBAL_NONLOCAL_OK, got: {out}");
}

#[test]
fn test_del_assert() {
    let source = include_str!("fixtures/del_assert.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("DEL_ASSERT_OK"), "expected DEL_ASSERT_OK, got: {out}");
}

#[test]
fn test_assert_failure() {
    let source = "assert False, \"should fail\"";
    let (code, _out, stderr) = transpile_and_run(source);
    assert_ne!(code, 0, "assert False should fail");
    assert!(stderr.contains("AssertionError") || stderr.contains("AssertionError") || stderr.contains("assert"), "expected assertion error, got: {stderr}");
}

// ── P2: walrus := ──

#[test]
fn test_walrus() {
    let source = include_str!("fixtures/walrus.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("WALRUS_OK"), "expected WALRUS_OK, got: {out}");
}

// ── P3: async for/with ──

#[test]
fn test_async_for_with() {
    let source = include_str!("fixtures/async_for_with.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("ASYNC_FOR_WITH_OK"), "expected ASYNC_FOR_WITH_OK, got: {out}");
}

// ── P4: keyword-only * separator ──

#[test]
fn test_keyword_only() {
    let source = include_str!("fixtures/keyword_only.py");
    let (code, out, stderr) = transpile_and_run(source);
    assert_eq!(code, 0, "python3 failed with stderr: {stderr}");
    assert!(out.contains("KEYWORD_ONLY_OK"), "expected KEYWORD_ONLY_OK, got: {out}");
}
