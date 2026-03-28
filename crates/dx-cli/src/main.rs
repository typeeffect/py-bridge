use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Write;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        print_usage();
        process::exit(1);
    }

    match args[1].as_str() {
        "check" => cmd_check(&args[2..]),
        "init" => cmd_init(&args[2..]),
        "lint" => cmd_lint(&args[2..]),
        "lsp" => cmd_lsp(),
        "watch" => cmd_watch(&args[2..]),
        "transpile" | "emit" => cmd_transpile(&args[2..]),
        "run" => cmd_run(&args[2..]),
        "parse" => cmd_parse(&args[2..]),
        "inspect" => cmd_inspect(&args[2..]),
        "help" | "--help" | "-h" => print_usage(),
        "version" | "--version" | "-V" => println!("dx 0.1.0"),
        other => {
            if other.ends_with(".dx") || other.ends_with(".py") {
                cmd_check(&args[1..]);
            } else {
                eprintln!("Unknown command: {other}");
                print_usage();
                process::exit(1);
            }
        }
    }
}

fn print_usage() {
    eprintln!("dx — the dx language toolchain\n");
    eprintln!("Usage: dx <command> [options] <file>\n");
    eprintln!("Commands:");
    eprintln!("  init                        Create a new dx project scaffold");
    eprintln!("  init --migrate [dir]        Scan .py files and suggest dx annotations");
    eprintln!("  check <file>                Type-check a .dx or .py file");
    eprintln!("  watch <file>                Watch file and re-check on save");
    eprintln!("  lint [--fix] <file>         Lint a .dx or .py file");
    eprintln!("  transpile [--target T] [--source-map] <file>  Transpile to target language");
    eprintln!("  run [--target T] <file>     Transpile and execute with python");
    eprintln!("  parse <file>                Parse and dump AST");
    eprintln!("  inspect <file>              Inspect .npy/.safetensors file for tensor shape");
    eprintln!("  lsp                         Start the LSP server (stdin/stdout)");
    eprintln!("  version                     Show version");
    eprintln!("  help                        Show this help");
    eprintln!();
    eprintln!("Targets: python (default), pytorch, jax");
}

fn read_source(path: &str) -> String {
    match fs::read_to_string(path) {
        Ok(src) => src,
        Err(e) => {
            eprintln!("Error reading {path}: {e}");
            process::exit(1);
        }
    }
}

/// Parsed transpile/run arguments.
struct TranspileArgs {
    target: String,
    file: String,
    source_map: bool,
}

/// Parse args for transpile/run: [--target T | --backend FILE | --source-map] <file>
fn parse_transpile_args(args: &[String]) -> TranspileArgs {
    if args.is_empty() {
        eprintln!("Error: no input file");
        process::exit(1);
    }

    let mut target = "python".to_string();
    let mut source_map = false;
    let mut file_idx = 0;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" | "-t" => {
                if i + 1 >= args.len() {
                    eprintln!("Error: --target requires a value");
                    process::exit(1);
                }
                target = match args[i + 1].as_str() {
                    "python" | "py" => "python".into(),
                    "pytorch" | "torch" => "pytorch".into(),
                    "jax" => "jax".into(),
                    "mps" => "mps".into(),
                    other => {
                        eprintln!("Unknown target: {other}. Available: python, pytorch, jax, mps");
                        process::exit(1);
                    }
                };
                i += 2;
                file_idx = i;
            }
            "--backend" | "-b" => {
                if i + 1 >= args.len() {
                    eprintln!("Error: --backend requires a TOML file path");
                    process::exit(1);
                }
                target = format!("toml:{}", args[i + 1]);
                i += 2;
                file_idx = i;
            }
            "--source-map" => {
                source_map = true;
                i += 1;
            }
            _ => {
                file_idx = i;
                i += 1;
            }
        }
    }

    if file_idx >= args.len() {
        eprintln!("Error: no input file");
        process::exit(1);
    }

    TranspileArgs { target, file: args[file_idx].clone(), source_map }
}

/// Create a PythonEmitter from a target string.
/// Supports "pytorch", "jax", "python", or "toml:<path>" for config-driven emission.
fn make_emitter(target: &str) -> dx_emit::PythonEmitter {
    if let Some(toml_path) = target.strip_prefix("toml:") {
        let config = dx_emit::BackendConfig::from_file(toml_path).unwrap_or_else(|e| {
            eprintln!("Error loading backend config: {e}");
            process::exit(1);
        });
        dx_emit::PythonEmitter::with_config(config)
    } else {
        // Try to find a TOML config in standard locations
        let candidates = [
            format!("backends/{target}.toml"),
            format!("../backends/{target}.toml"),
        ];
        for path in &candidates {
            if std::path::Path::new(path).exists() {
                match dx_emit::BackendConfig::from_file(path) {
                    Ok(config) => {
                        eprintln!("dx: using backend config {path}");
                        return dx_emit::PythonEmitter::with_config(config);
                    }
                    Err(e) => {
                        eprintln!("dx: warning: failed to load {path}: {e}");
                    }
                }
            }
        }

        // Fallback to hardcoded dialect
        match target {
            "pytorch" => dx_emit::PythonEmitter::with_dialect(dx_emit::python::Dialect::PyTorch),
            "jax" => dx_emit::PythonEmitter::with_dialect(dx_emit::python::Dialect::Jax),
            _ => dx_emit::PythonEmitter::new(),
        }
    }
}

// ── dx init ──────────────────────────────────────────────────────────────────

const DX_TOML_TEMPLATE: &str = r#"[project]
name = "my-dx-project"
version = "0.1.0"

[targets]
default = "pytorch"

# Uncomment for custom backend:
# [backend]
# config = "backends/custom.toml"
"#;

const DEMO_PY_TEMPLATE: &str = r#"# demo.py — sample dx program
#
# Run with:  dx run --target pytorch examples/demo.py
#            dx run --target jax examples/demo.py

import numpy as np

class Linear:
    w: Tensor[10, 5] = None
    b: Tensor[10] = None

def forward(model, x):
    return model.w @ x + model.b

def loss(model, x, target):
    pred = forward(model, x)
    diff = pred - target
    return np.sum(diff * diff)

# Leibniz derivative
def train_step(model, x, target, lr):
    grads = d loss(model, x, target) / d model
    return model - lr * grads

# Init
np.random.seed(42)
model = Linear(
    w=np.random.randn(10, 5) * 0.1,
    b=np.zeros(10)
)

x = np.random.randn(5)
target = np.random.randn(10)

# Train
for step in range(100):
    model = train_step(model, x, target, 0.01)
    if step % 20 == 0:
        l = loss(model, x, target)
        print(f"step {step}  loss={l:.6f}")
"#;

fn cmd_init(args: &[String]) {
    // Check for --migrate flag
    if args.iter().any(|a| a == "--migrate") {
        let dir = args.iter()
            .find(|a| *a != "--migrate")
            .map(|s| s.as_str())
            .unwrap_or(".");
        cmd_init_migrate(dir);
        return;
    }

    // Plain init: create dx.toml and examples/demo.py
    let toml_path = std::path::Path::new("dx.toml");
    let demo_dir = std::path::Path::new("examples");
    let demo_path = demo_dir.join("demo.py");

    if toml_path.exists() {
        eprintln!("dx.toml already exists, skipping");
    } else {
        fs::write(toml_path, DX_TOML_TEMPLATE).unwrap_or_else(|e| {
            eprintln!("Error writing dx.toml: {e}");
            process::exit(1);
        });
        println!("  created dx.toml");
    }

    if demo_path.exists() {
        eprintln!("examples/demo.py already exists, skipping");
    } else {
        fs::create_dir_all(demo_dir).unwrap_or_else(|e| {
            eprintln!("Error creating examples/: {e}");
            process::exit(1);
        });
        fs::write(&demo_path, DEMO_PY_TEMPLATE).unwrap_or_else(|e| {
            eprintln!("Error writing examples/demo.py: {e}");
            process::exit(1);
        });
        println!("  created examples/demo.py");
    }

    println!("\nProject initialized. Next steps:");
    println!("  dx check examples/demo.py");
    println!("  dx run --target pytorch examples/demo.py");
}

// ── dx init --migrate ────────────────────────────────────────────────────────

/// A single migration suggestion for a Python file.
struct MigrateSuggestion {
    line: usize,
    snippet: String,
    suggestion: String,
}

fn cmd_init_migrate(dir: &str) {
    let dir_path = std::path::Path::new(dir);
    if !dir_path.is_dir() {
        eprintln!("Error: {dir} is not a directory");
        process::exit(1);
    }

    // Collect .py files (non-recursive — scan top-level only)
    let py_files: Vec<_> = match fs::read_dir(dir_path) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |ext| ext == "py"))
            .collect(),
        Err(e) => {
            eprintln!("Error reading directory {dir}: {e}");
            process::exit(1);
        }
    };

    if py_files.is_empty() {
        println!("No .py files found in {dir}");
        return;
    }

    println!("Scanning {} .py files...", py_files.len());

    let mut files_with_suggestions = 0u32;
    let mut files_clean = 0u32;

    for py_path in &py_files {
        let filename = py_path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?");

        let src = match fs::read_to_string(py_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{filename}: error reading: {e}");
                continue;
            }
        };

        let suggestions = scan_py_for_suggestions(&src);

        if suggestions.is_empty() {
            println!("{filename}:");
            println!("  no dimension annotations found — OK for utility functions");
            files_clean += 1;
        } else {
            println!("{filename}:");
            for s in &suggestions {
                println!("  line {}: {} → {}", s.line, s.snippet, s.suggestion);
            }
            files_with_suggestions += 1;
        }
    }

    println!(
        "{} file(s) with suggestions, {} file(s) clean",
        files_with_suggestions, files_clean
    );
}

/// Scan a Python source string line-by-line for patterns that suggest dx annotations.
fn scan_py_for_suggestions(src: &str) -> Vec<MigrateSuggestion> {
    let mut suggestions = Vec::new();

    for (line_idx, line) in src.lines().enumerate() {
        let line_num = line_idx + 1;
        let trimmed = line.trim();

        // Pattern: np.random.randn(N, M) → Tensor[N, M]
        if let Some(start) = trimmed.find("np.random.randn(") {
            let after = &trimmed[start + 16..];
            if let Some(end) = after.find(')') {
                let args_str = &after[..end];
                let parts: Vec<&str> = args_str.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 2 && parts.iter().all(|p| p.chars().all(|c| c.is_alphanumeric() || c == '_')) {
                    suggestions.push(MigrateSuggestion {
                        line: line_num,
                        snippet: format!("np.random.randn({})", args_str),
                        suggestion: format!("Tensor[{}]", parts.join(", ")),
                    });
                }
            }
        }

        // Pattern: np.zeros(N, M) or np.zeros((N, M)) → Tensor[N, M]
        for func in &["np.zeros(", "np.ones(", "np.empty("] {
            if let Some(start) = trimmed.find(func) {
                let after = &trimmed[start + func.len()..];
                // Handle both np.zeros(N, M) and np.zeros((N, M))
                let inner = if after.starts_with('(') {
                    // np.zeros((N, M))
                    if let Some(end) = after.find("))") {
                        Some(&after[1..end])
                    } else {
                        None
                    }
                } else if let Some(end) = after.find(')') {
                    Some(&after[..end])
                } else {
                    None
                };

                if let Some(args_str) = inner {
                    let parts: Vec<&str> = args_str.split(',').map(|s| s.trim()).collect();
                    if parts.len() >= 2 && parts.iter().all(|p| p.chars().all(|c| c.is_alphanumeric() || c == '_')) {
                        suggestions.push(MigrateSuggestion {
                            line: line_num,
                            snippet: format!("{}{args_str})", func),
                            suggestion: format!("Tensor[{}]", parts.join(", ")),
                        });
                    }
                }
            }
        }

        // Pattern: @ operator (matmul) → suggest dimension annotations
        if trimmed.contains(" @ ") && !trimmed.starts_with('#') {
            // Find the operands around @
            if let Some(at_pos) = trimmed.find(" @ ") {
                let lhs = trimmed[..at_pos].trim();
                let rhs = trimmed[at_pos + 3..].trim();
                // Extract last token of lhs and first token of rhs
                let lhs_name = lhs.rsplit(|c: char| !c.is_alphanumeric() && c != '_' && c != '.').next().unwrap_or(lhs);
                let rhs_name = rhs.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.').next().unwrap_or(rhs);
                if !lhs_name.is_empty() && !rhs_name.is_empty() {
                    suggestions.push(MigrateSuggestion {
                        line: line_num,
                        snippet: format!("{lhs_name} @ {rhs_name}"),
                        suggestion: format!("consider adding Tensor[out, inp] to {lhs_name}"),
                    });
                }
            }
        }

        // Pattern: .backward() → suggest d expr / d var
        if trimmed.contains(".backward()") && !trimmed.starts_with('#') {
            let obj = trimmed.split(".backward()").next().unwrap_or("").trim();
            // Take the last identifier
            let obj_name = obj.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or(obj);
            suggestions.push(MigrateSuggestion {
                line: line_num,
                snippet: format!("{obj_name}.backward()"),
                suggestion: format!("consider d {obj_name} / d model syntax"),
            });
        }

        // Pattern: torch.Tensor type annotation → suggest Tensor[?, ?]
        if trimmed.contains("torch.Tensor") && !trimmed.starts_with('#') {
            suggestions.push(MigrateSuggestion {
                line: line_num,
                snippet: "torch.Tensor".to_string(),
                suggestion: "Tensor[?, ?]".to_string(),
            });
        }

        // Pattern: : torch.Tensor or : Tensor in class field → suggest dimensions
        if (trimmed.contains(": torch.Tensor") || trimmed.contains(": Tensor"))
            && !trimmed.starts_with('#')
            && !trimmed.starts_with("def ")
        {
            let annotation = if trimmed.contains(": torch.Tensor") {
                "torch.Tensor"
            } else {
                "Tensor"
            };
            // Only suggest if no dimensions already specified
            if !trimmed.contains("Tensor[") {
                suggestions.push(MigrateSuggestion {
                    line: line_num,
                    snippet: format!(": {annotation}"),
                    suggestion: format!("consider adding dimensions: Tensor[?, ?]"),
                });
            }
        }

        // Pattern: torch.randn(N, M) → Tensor[N, M]
        if let Some(start) = trimmed.find("torch.randn(") {
            let after = &trimmed[start + 12..];
            if let Some(end) = after.find(')') {
                let args_str = &after[..end];
                let parts: Vec<&str> = args_str.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 2 && parts.iter().all(|p| p.chars().all(|c| c.is_alphanumeric() || c == '_')) {
                    suggestions.push(MigrateSuggestion {
                        line: line_num,
                        snippet: format!("torch.randn({})", args_str),
                        suggestion: format!("Tensor[{}]", parts.join(", ")),
                    });
                }
            }
        }

        // Pattern: torch.zeros(N, M) → Tensor[N, M]
        if let Some(start) = trimmed.find("torch.zeros(") {
            let after = &trimmed[start + 12..];
            if let Some(end) = after.find(')') {
                let args_str = &after[..end];
                let parts: Vec<&str> = args_str.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 2 && parts.iter().all(|p| p.chars().all(|c| c.is_alphanumeric() || c == '_')) {
                    suggestions.push(MigrateSuggestion {
                        line: line_num,
                        snippet: format!("torch.zeros({})", args_str),
                        suggestion: format!("Tensor[{}]", parts.join(", ")),
                    });
                }
            }
        }
    }

    suggestions
}

fn cmd_lint(args: &[String]) {
    if args.is_empty() {
        eprintln!("Error: no input file");
        process::exit(1);
    }

    let mut fix = false;
    let mut file_arg = &args[0];
    for (i, arg) in args.iter().enumerate() {
        match arg.as_str() {
            "--fix" => fix = true,
            _ => file_arg = &args[i],
        }
    }
    let _ = fix; // reserved for future auto-fix

    let path = file_arg;
    let src = read_source(path);

    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let result = dx_lint::lint(&module);

    if result.diagnostics.is_empty() {
        println!("{path}: no lint issues");
    } else {
        let mut errors = 0u32;
        for diag in &result.diagnostics {
            let (line, col) = offset_to_line_col(&src, diag.span.start as usize);
            let sev = match diag.severity {
                dx_lint::Severity::Error => { errors += 1; "error" }
                dx_lint::Severity::Warning => "warning",
                dx_lint::Severity::Info => "info",
            };
            eprintln!("{path}:{line}:{col}: {sev}: [{}] {}", diag.rule, diag.message);
            if let Some(fix) = &diag.fix {
                eprintln!("  fix: {}", fix.description);
            }
        }
        eprintln!("\n{} diagnostic(s) total", result.diagnostics.len());
        if errors > 0 {
            process::exit(1);
        }
    }
}

fn cmd_lsp() {
    // Try to exec dx-lsp binary from the same directory as dx.
    let exe = std::env::current_exe().ok();
    let lsp_name = "dx-lsp";

    if let Some(ref exe_path) = exe {
        if let Some(dir) = exe_path.parent() {
            let lsp_path = dir.join(lsp_name);
            if lsp_path.exists() {
                let status = process::Command::new(&lsp_path)
                    .stdin(process::Stdio::inherit())
                    .stdout(process::Stdio::inherit())
                    .stderr(process::Stdio::inherit())
                    .status();
                match status {
                    Ok(s) => process::exit(s.code().unwrap_or(1)),
                    Err(e) => {
                        eprintln!("Error running dx-lsp: {e}");
                        process::exit(1);
                    }
                }
            }
        }
    }

    // Fallback: try PATH.
    let status = process::Command::new(lsp_name)
        .stdin(process::Stdio::inherit())
        .stdout(process::Stdio::inherit())
        .stderr(process::Stdio::inherit())
        .status();
    match status {
        Ok(s) => process::exit(s.code().unwrap_or(1)),
        Err(_) => {
            eprintln!("dx-lsp binary not found.");
            eprintln!("Build it with: cargo build -p dx-lsp");
            process::exit(1);
        }
    }
}

fn cmd_check(args: &[String]) {
    if args.is_empty() {
        eprintln!("Error: no input file");
        process::exit(1);
    }
    let path = &args[0];
    let src = read_source(path);

    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let result = dx_check::Checker::new().with_module_path(path).check_module(&module);

    // Build set of lines with "# type: ignore" comments
    let ignore_lines = build_type_ignore_set(&src);

    // Filter errors: remove those on lines with "# type: ignore"
    let filtered_errors: Vec<_> = result.errors.iter()
        .filter(|err| {
            let (line, _) = offset_to_line_col(&src, err.span.start as usize);
            !ignore_lines.contains(&line)
        })
        .collect();

    if filtered_errors.is_empty() {
        println!("{path}: OK ({} statements)", module.stmts.len());
    } else {
        for err in &filtered_errors {
            let (line, col) = offset_to_line_col(&src, err.span.start as usize);
            eprintln!("{path}:{line}:{col}: error: {err}");
        }
        process::exit(1);
    }
}

fn cmd_transpile(args: &[String]) {
    let ta = parse_transpile_args(args);
    let src = read_source(&ta.file);
    let path = &ta.file;

    // Parse
    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();

    // Check — dimension errors block transpilation, others are warnings
    {
        let tokens2 = dx_parser::Lexer::new(&src, 0).tokenize();
        let module2 = dx_parser::Parser::new(tokens2).parse_module();
        let result = dx_check::Checker::new().with_module_path(path).check_module(&module2);
        let mut has_dim_error = false;
        for err in &result.errors {
            let msg = format!("{err}");
            let (line, col) = offset_to_line_col(&src, err.span.start as usize);
            if is_dimension_error(&msg) {
                eprintln!("{path}:{line}:{col}: error: {err}");
                has_dim_error = true;
            } else {
                eprintln!("{path}:{line}:{col}: warning: {err}");
            }
        }
        if has_dim_error {
            process::exit(1);
        }
    }

    // Emit
    let emitter = make_emitter(&ta.target);
    let emitter = if ta.source_map { emitter.with_source_map(src.clone()) } else { emitter };
    let output = emitter.emit_module(&module);
    print!("{output}");
}

fn cmd_run(args: &[String]) {
    let ta = parse_transpile_args(args);
    let src = read_source(&ta.file);
    let path = &ta.file;
    let target = &ta.target;

    // Parse
    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();

    // Type check — block on dimension errors
    {
        let tokens2 = dx_parser::Lexer::new(&src, 0).tokenize();
        let module2 = dx_parser::Parser::new(tokens2).parse_module();
        let result = dx_check::Checker::new().with_module_path(path).check_module(&module2);
        let dim_errors: Vec<_> = result.errors.iter()
            .filter(|e| is_dimension_error(&format!("{e}")))
            .collect();
        if !dim_errors.is_empty() {
            for err in &dim_errors {
                let (line, col) = offset_to_line_col(&src, err.span.start as usize);
                eprintln!("{path}:{line}:{col}: error: {err}");
            }
            process::exit(1);
        }
    }

    // Emit
    let emitter = make_emitter(target);
    let emitter = if ta.source_map { emitter.with_source_map(src.clone()) } else { emitter };
    let output = emitter.emit_module(&module);

    // Write to temp file and execute
    let tmp_dir = env::temp_dir();
    let stem = std::path::Path::new(&path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("dx_out");
    let target_label = if target.starts_with("toml:") { "custom" } else { &target };
    let tmp_path = tmp_dir.join(format!("dx_run_{stem}_{target_label}.py"));

    let mut f = fs::File::create(&tmp_path).unwrap_or_else(|e| {
        eprintln!("Error creating temp file: {e}");
        process::exit(1);
    });
    f.write_all(output.as_bytes()).unwrap_or_else(|e| {
        eprintln!("Error writing temp file: {e}");
        process::exit(1);
    });
    drop(f);

    eprintln!("dx: transpiled {path} → {target_label}, running...");
    eprintln!("dx: {}", tmp_path.display());

    let status = process::Command::new("python3")
        .arg(&tmp_path)
        .status()
        .unwrap_or_else(|e| {
            eprintln!("Error running python3: {e}");
            process::exit(1);
        });

    process::exit(status.code().unwrap_or(1));
}

/// Check if a type error is a dimension mismatch (e.g. "expected 128, got 228").
/// Dimension errors have numeric values; type errors have type names like "int", "bool".
fn is_dimension_error(msg: &str) -> bool {
    // Pattern: "expected <number>, got <number>"
    if let Some(idx) = msg.find("expected ") {
        let after = &msg[idx + 9..];
        if let Some(comma) = after.find(", got ") {
            let expected_part = &after[..comma];
            let got_part = &after[comma + 6..];
            return expected_part.chars().all(|c| c.is_ascii_digit())
                && got_part.trim().chars().all(|c| c.is_ascii_digit());
        }
    }
    false
}

fn cmd_inspect(args: &[String]) {
    if args.is_empty() {
        eprintln!("Error: no input file");
        eprintln!("Usage: dx inspect <file.npy|file.safetensors>");
        process::exit(1);
    }
    let path = &args[0];

    match dx_check::file_inspect::inspect_file(path) {
        Some(info) => {
            println!("{}: {}", path, dx_check::file_inspect::format_tensor_type(&info));
        }
        None => {
            eprintln!("Could not inspect {path}: unsupported format or file not found");
            process::exit(1);
        }
    }
}

fn cmd_parse(args: &[String]) {
    if args.is_empty() {
        eprintln!("Error: no input file");
        process::exit(1);
    }
    let src = read_source(&args[0]);

    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();

    for stmt in &module.stmts {
        println!("{:#?}", stmt);
    }
}

fn cmd_watch(args: &[String]) {
    if args.is_empty() {
        eprintln!("Error: no input file");
        process::exit(1);
    }
    let path = &args[0];

    // Verify file exists
    if !std::path::Path::new(path).exists() {
        eprintln!("Error: file not found: {path}");
        process::exit(1);
    }

    // Initial check
    run_check_and_lint(path);

    eprintln!("Watching {path}... (Ctrl+C to stop)");

    use notify::{Watcher, RecursiveMode, Event, EventKind};
    use std::sync::mpsc;
    use std::time::Duration;

    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res: Result<Event, _>| {
        if let Ok(event) = res {
            if matches!(event.kind, EventKind::Modify(_)) {
                let _ = tx.send(());
            }
        }
    })
    .unwrap_or_else(|e| {
        eprintln!("Error creating file watcher: {e}");
        process::exit(1);
    });

    watcher
        .watch(std::path::Path::new(path), RecursiveMode::NonRecursive)
        .unwrap_or_else(|e| {
            eprintln!("Error watching {path}: {e}");
            process::exit(1);
        });

    // Debounce: wait 100ms after last change before re-checking
    loop {
        if rx.recv().is_ok() {
            // Drain any additional events (debounce)
            while rx.recv_timeout(Duration::from_millis(100)).is_ok() {}
            run_check_and_lint(path);
        }
    }
}

fn run_check_and_lint(path: &str) {
    let src = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[{}] Error reading {path}: {e}", timestamp());
            return;
        }
    };

    let tokens = dx_parser::Lexer::new(&src, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();

    // Type check
    let result = dx_check::Checker::new().with_module_path(path).check_module(&module);

    // Lint
    let lint_result = dx_lint::lint(&module);

    let n_errors = result.errors.len();
    let n_warnings = lint_result.diagnostics.len();

    if n_errors == 0 && n_warnings == 0 {
        eprintln!(
            "[{}] OK \u{2014} 0 errors, 0 warnings ({} statements)",
            timestamp(),
            module.stmts.len()
        );
    } else {
        for err in &result.errors {
            let (line, col) = offset_to_line_col(&src, err.span.start as usize);
            eprintln!("[{}] {path}:{line}:{col}: error: {err}", timestamp());
        }
        for diag in &lint_result.diagnostics {
            let (line, col) = offset_to_line_col(&src, diag.span.start as usize);
            eprintln!(
                "[{}] {path}:{line}:{col}: warning: [{}] {}",
                timestamp(),
                diag.rule,
                diag.message
            );
        }
        eprintln!("[{}] {} error(s), {} warning(s)", timestamp(), n_errors, n_warnings);
    }
}

fn timestamp() -> String {
    use std::time::SystemTime;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    let secs = now.as_secs() % 86400;
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

fn offset_to_line_col(src: &str, offset: usize) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (i, ch) in src.char_indices() {
        if i >= offset { break; }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Build a set of line numbers that contain "# type: ignore" comments.
/// A `# type: ignore` on a line by itself before any docstrings, imports,
/// or code silences all errors in the file.
fn build_type_ignore_set(src: &str) -> HashSet<usize> {
    let mut ignore_lines = HashSet::new();
    let mut all_lines = false;
    let mut seen_code = false;
    for (i, line) in src.lines().enumerate() {
        let line_num = i + 1;
        let trimmed = line.trim();

        if trimmed.contains("# type: ignore") {
            if !seen_code && !trimmed.contains("# type: ignore[") {
                // File-level ignore: before any real code
                all_lines = true;
                break;
            }
            ignore_lines.insert(line_num);
        }

        // File-level ignores are allowed only before any non-comment content.
        // Docstrings count as content and therefore block the file-wide form.
        if !seen_code && !trimmed.is_empty() && !trimmed.starts_with('#') {
            seen_code = true;
        }
    }
    if all_lines {
        for i in 1..=src.lines().count() {
            ignore_lines.insert(i);
        }
    }
    ignore_lines
}
