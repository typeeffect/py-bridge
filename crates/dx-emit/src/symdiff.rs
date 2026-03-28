//! Symbolic differentiation engine for `@smooth_primitive` autodiscovery.
//!
//! Operates on UIR `Expr` AST. Given a function body and its parameter names,
//! produces **jacobian rows**: one derivative expression `∂f/∂param_i` per parameter.
//! The emitter then inlines these into the backward closure.
//!
//! Safety: when the engine encounters an expression it cannot differentiate
//! (unknown function call, indexing, loop variable, etc.) it records a warning.
//! The emitter checks these warnings and reports them so the user knows to
//! provide an explicit `@backward` instead of relying on autodiscovery.

use dx_ir::uir::*;
use dx_ir::Span;

/// Result of jacobian row computation: derivatives + any warnings.
pub struct JacobianResult {
    pub rows: Vec<Expr>,
    pub warnings: Vec<String>,
}

/// Compute jacobian rows with safety checks.
/// Returns derivatives and any warnings about unsupported expressions.
pub fn jacobian_rows(body: &Expr, params: &[&str]) -> JacobianResult {
    let mut warnings = Vec::new();
    let rows = params.iter().map(|p| {
        let d = differentiate(body, p, &mut warnings);
        simplify(&d)
    }).collect();
    JacobianResult { rows, warnings }
}

/// Differentiate a single expression w.r.t. one variable.
/// Unsupported sub-expressions push a message into `warnings` and return 0.
pub fn differentiate(expr: &Expr, var: &str, warnings: &mut Vec<String>) -> Expr {
    let span = expr.span;
    match &expr.kind {
        // d/dx(x) = 1
        ExprKind::Ident(name) if name == var => float_expr(1.0, span),

        // d/dx(c) = 0 (constant or other variable)
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_)
        | ExprKind::Str(_) | ExprKind::None | ExprKind::Ellipsis => float_expr(0.0, span),
        ExprKind::Ident(_) => float_expr(0.0, span),

        // d/dx(a + b) = d/dx(a) + d/dx(b)
        ExprKind::BinOp { op: BinOp::Add, left, right } => {
            mk_binop(BinOp::Add, differentiate(left, var, warnings), differentiate(right, var, warnings), span)
        }

        // d/dx(a - b) = d/dx(a) - d/dx(b)
        ExprKind::BinOp { op: BinOp::Sub, left, right } => {
            mk_binop(BinOp::Sub, differentiate(left, var, warnings), differentiate(right, var, warnings), span)
        }

        // d/dx(a * b) = a * d/dx(b) + b * d/dx(a)
        ExprKind::BinOp { op: BinOp::Mul, left, right } => {
            let da = differentiate(left, var, warnings);
            let db = differentiate(right, var, warnings);
            mk_binop(
                BinOp::Add,
                mk_binop(BinOp::Mul, (**left).clone(), db, span),
                mk_binop(BinOp::Mul, (**right).clone(), da, span),
                span,
            )
        }

        // d/dx(a / b) = (d/dx(a) * b - a * d/dx(b)) / (b * b)
        ExprKind::BinOp { op: BinOp::Div, left, right } => {
            let da = differentiate(left, var, warnings);
            let db = differentiate(right, var, warnings);
            let num = mk_binop(
                BinOp::Sub,
                mk_binop(BinOp::Mul, da, (**right).clone(), span),
                mk_binop(BinOp::Mul, (**left).clone(), db, span),
                span,
            );
            let den = mk_binop(BinOp::Mul, (**right).clone(), (**right).clone(), span);
            mk_binop(BinOp::Div, num, den, span)
        }

        // d/dx(a ** n) = n * a ** (n-1) * d/dx(a)
        ExprKind::BinOp { op: BinOp::Pow, left, right } => {
            let da = differentiate(left, var, warnings);
            // n * a^(n-1)
            let n_minus_1 = mk_binop(BinOp::Sub, (**right).clone(), float_expr(1.0, span), span);
            let pow_part = mk_binop(BinOp::Pow, (**left).clone(), n_minus_1, span);
            let coeff = mk_binop(BinOp::Mul, (**right).clone(), pow_part, span);
            mk_binop(BinOp::Mul, coeff, da, span)
        }

        // d/dx(-a) = -d/dx(a)
        ExprKind::UnaryOp { op: UnaryOp::Neg, operand } => {
            Expr {
                kind: ExprKind::UnaryOp { op: UnaryOp::Neg, operand: Box::new(differentiate(operand, var, warnings)) },
                span,
            }
        }

        // np.func(a) — chain rule for known math functions
        ExprKind::Call { func, args, .. } => {
            if let Some(np_func) = extract_np_func(func) {
                if args.len() == 1 {
                    let a = &args[0];
                    let da = differentiate(a, var, warnings);
                    let inner_deriv = match np_func {
                        "exp" => mk_np_call("exp", a.clone(), span),
                        "log" => mk_binop(BinOp::Div, float_expr(1.0, span), a.clone(), span),
                        "sqrt" => mk_binop(
                            BinOp::Div,
                            float_expr(1.0, span),
                            mk_binop(BinOp::Mul, float_expr(2.0, span), mk_np_call("sqrt", a.clone(), span), span),
                            span,
                        ),
                        "sin" => mk_np_call("cos", a.clone(), span),
                        "cos" => Expr {
                            kind: ExprKind::UnaryOp {
                                op: UnaryOp::Neg,
                                operand: Box::new(mk_np_call("sin", a.clone(), span)),
                            },
                            span,
                        },
                        "tanh" => {
                            let tanh_a = mk_np_call("tanh", a.clone(), span);
                            mk_binop(
                                BinOp::Sub,
                                float_expr(1.0, span),
                                mk_binop(BinOp::Pow, tanh_a, float_expr(2.0, span), span),
                                span,
                            )
                        }
                        "abs" => mk_np_call("sign", a.clone(), span),
                        _ => {
                            if references_var(expr, var) {
                                warnings.push(format!(
                                    "cannot differentiate np.{}() — unknown function. \
                                     Provide @backward for correct gradients", np_func
                                ));
                            }
                            return float_expr(0.0, span);
                        }
                    };
                    // Chain rule: f'(a) * da
                    return mk_binop(BinOp::Mul, inner_deriv, da, span);
                }
            }
            // Non-np call or multi-arg np call
            if references_var(expr, var) {
                let func_name = brief_expr_str(func);
                warnings.push(format!(
                    "cannot differentiate call to {} — only np.{{exp,log,sqrt,sin,cos,tanh,abs}} \
                     are supported. Provide @backward for correct gradients", func_name
                ));
            }
            float_expr(0.0, span)
        }

        // Ternary: d/dx(a if cond else b) — differentiate both branches
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            Expr {
                kind: ExprKind::IfExpr {
                    cond: cond.clone(),
                    then_expr: Box::new(differentiate(then_expr, var, warnings)),
                    else_expr: Box::new(differentiate(else_expr, var, warnings)),
                },
                span,
            }
        }

        // Index: arr[i] — cannot differentiate
        ExprKind::Index { .. } => {
            if references_var(expr, var) {
                warnings.push(format!(
                    "cannot differentiate indexing expression — \
                     provide @backward for correct gradients"
                ));
            }
            float_expr(0.0, span)
        }

        // Member access: obj.field — cannot differentiate
        ExprKind::Member { .. } => {
            if references_var(expr, var) {
                warnings.push(format!(
                    "cannot differentiate member access expression — \
                     provide @backward for correct gradients"
                ));
            }
            float_expr(0.0, span)
        }

        // Anything else (Lambda, List, For, etc.) — cannot differentiate
        _ => {
            if references_var(expr, var) {
                let kind_name = expr_kind_name(expr);
                warnings.push(format!(
                    "cannot differentiate {} expression — \
                     provide @backward for correct gradients", kind_name
                ));
            }
            float_expr(0.0, span)
        }
    }
}

/// Short description of an expression for error messages.
fn brief_expr_str(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Ident(name) => name.clone(),
        ExprKind::Member { obj, field } => format!("{}.{}", brief_expr_str(obj), field),
        _ => "<expr>".into(),
    }
}

/// Name of an expression kind for error messages.
fn expr_kind_name(expr: &Expr) -> &'static str {
    match &expr.kind {
        ExprKind::Lambda { .. } => "lambda",
        ExprKind::List(_) => "list",
        ExprKind::Tuple(_) => "tuple",
        ExprKind::Set(_) => "set",
        ExprKind::Dict { .. } => "dict",
        ExprKind::ListComp { .. } => "list comprehension",
        ExprKind::Await(_) => "await",
        ExprKind::Yield(_) => "yield",
        _ => "unsupported",
    }
}

/// Simplify an expression: constant folding and algebraic identities.
pub fn simplify(expr: &Expr) -> Expr {
    let span = expr.span;
    match &expr.kind {
        ExprKind::BinOp { op, left, right } => {
            let l = simplify(left);
            let r = simplify(right);

            // Constant folding
            if let (Some(lv), Some(rv)) = (as_float(&l), as_float(&r)) {
                let result = match op {
                    BinOp::Add => Some(lv + rv),
                    BinOp::Sub => Some(lv - rv),
                    BinOp::Mul => Some(lv * rv),
                    BinOp::Div if rv != 0.0 => Some(lv / rv),
                    BinOp::Pow => Some(lv.powf(rv)),
                    _ => None,
                };
                if let Some(v) = result {
                    return float_expr(v, span);
                }
            }

            match op {
                // 0 + x → x, x + 0 → x
                BinOp::Add => {
                    if is_zero(&l) { return r; }
                    if is_zero(&r) { return l; }
                }
                // x - 0 → x, 0 - x → -x
                BinOp::Sub => {
                    if is_zero(&r) { return l; }
                    if is_zero(&l) {
                        return simplify(&Expr {
                            kind: ExprKind::UnaryOp { op: UnaryOp::Neg, operand: Box::new(r) },
                            span,
                        });
                    }
                }
                // 0 * x → 0, x * 0 → 0, 1 * x → x, x * 1 → x
                BinOp::Mul => {
                    if is_zero(&l) || is_zero(&r) { return float_expr(0.0, span); }
                    if is_one(&l) { return r; }
                    if is_one(&r) { return l; }
                }
                // 0 / x → 0, x / 1 → x
                BinOp::Div => {
                    if is_zero(&l) { return float_expr(0.0, span); }
                    if is_one(&r) { return l; }
                }
                // x ** 0 → 1, x ** 1 → x
                BinOp::Pow => {
                    if is_zero(&r) { return float_expr(1.0, span); }
                    if is_one(&r) { return l; }
                }
                _ => {}
            }

            mk_binop(*op, l, r, span)
        }

        ExprKind::UnaryOp { op: UnaryOp::Neg, operand } => {
            let inner = simplify(operand);
            if is_zero(&inner) { return float_expr(0.0, span); }
            // -(-x) → x
            if let ExprKind::UnaryOp { op: UnaryOp::Neg, operand: inner2 } = &inner.kind {
                return (**inner2).clone();
            }
            if let Some(v) = as_float(&inner) {
                return float_expr(-v, span);
            }
            Expr { kind: ExprKind::UnaryOp { op: UnaryOp::Neg, operand: Box::new(inner) }, span }
        }

        ExprKind::Call { func, args, kwargs } => {
            let args: Vec<Expr> = args.iter().map(|a| simplify(a)).collect();
            Expr {
                kind: ExprKind::Call {
                    func: func.clone(),
                    args,
                    kwargs: kwargs.clone(),
                },
                span,
            }
        }

        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            Expr {
                kind: ExprKind::IfExpr {
                    cond: cond.clone(),
                    then_expr: Box::new(simplify(then_expr)),
                    else_expr: Box::new(simplify(else_expr)),
                },
                span,
            }
        }

        _ => expr.clone(),
    }
}

// ── Helpers ──

fn float_expr(v: f64, span: Span) -> Expr {
    Expr { kind: ExprKind::Float(v), span }
}

fn mk_binop(op: BinOp, left: Expr, right: Expr, span: Span) -> Expr {
    Expr {
        kind: ExprKind::BinOp { op, left: Box::new(left), right: Box::new(right) },
        span,
    }
}

/// Build `np.func(arg)` call expression.
fn mk_np_call(func_name: &str, arg: Expr, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Call {
            func: Box::new(Expr {
                kind: ExprKind::Member {
                    obj: Box::new(Expr { kind: ExprKind::Ident("np".into()), span }),
                    field: func_name.into(),
                },
                span,
            }),
            args: vec![arg],
            kwargs: vec![],
        },
        span,
    }
}

/// Extract the function name from an `np.func` member call.
/// Returns `Some("exp")` for `np.exp(...)`, `None` for other call patterns.
fn extract_np_func(func: &Expr) -> Option<&str> {
    if let ExprKind::Member { obj, field } = &func.kind {
        if let ExprKind::Ident(name) = &obj.kind {
            if name == "np" || name == "_np" {
                return Some(field.as_str());
            }
        }
    }
    None
}

fn as_float(e: &Expr) -> Option<f64> {
    match &e.kind {
        ExprKind::Float(v) => Some(*v),
        ExprKind::Int(v) => Some(*v as f64),
        _ => None,
    }
}

fn is_zero(e: &Expr) -> bool {
    matches!(as_float(e), Some(v) if v == 0.0)
}

fn is_one(e: &Expr) -> bool {
    matches!(as_float(e), Some(v) if v == 1.0)
}

/// Check if an expression references a given variable.
pub fn references_var(expr: &Expr, var: &str) -> bool {
    match &expr.kind {
        ExprKind::Ident(name) => name == var,
        ExprKind::BinOp { left, right, .. } => references_var(left, var) || references_var(right, var),
        ExprKind::UnaryOp { operand, .. } => references_var(operand, var),
        ExprKind::Call { func, args, kwargs } => {
            references_var(func, var) || args.iter().any(|a| references_var(a, var))
            || kwargs.iter().any(|(_, v)| references_var(v, var))
        }
        ExprKind::Member { obj, .. } => references_var(obj, var),
        ExprKind::IfExpr { cond, then_expr, else_expr } => {
            references_var(cond, var) || references_var(then_expr, var) || references_var(else_expr, var)
        }
        ExprKind::Index { obj, index } => references_var(obj, var) || references_var(index, var),
        ExprKind::Lambda { body, .. } => references_var(body, var),
        ExprKind::List(elts) | ExprKind::Tuple(elts) | ExprKind::Set(elts) => {
            elts.iter().any(|e| references_var(e, var))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> Span { Span::dummy() }

    fn ident(name: &str) -> Expr {
        Expr { kind: ExprKind::Ident(name.into()), span: span() }
    }

    fn float(v: f64) -> Expr {
        Expr { kind: ExprKind::Float(v), span: span() }
    }

    fn binop(op: BinOp, l: Expr, r: Expr) -> Expr {
        Expr { kind: ExprKind::BinOp { op, left: Box::new(l), right: Box::new(r) }, span: span() }
    }

    fn np_call(func: &str, arg: Expr) -> Expr {
        mk_np_call(func, arg, span())
    }

    /// Helper: emit simplified derivative as string for easy comparison.
    fn diff_str(expr: &Expr, var: &str) -> String {
        let mut warnings = Vec::new();
        let d = differentiate(expr, var, &mut warnings);
        let s = simplify(&d);
        expr_to_string(&s)
    }

    fn expr_to_string(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Float(v) => {
                if *v == (*v as i64) as f64 && v.abs() < 1e15 {
                    format!("{}.0", *v as i64)
                } else {
                    format!("{}", v)
                }
            }
            ExprKind::Int(v) => v.to_string(),
            ExprKind::Ident(s) => s.clone(),
            ExprKind::BinOp { op, left, right } => {
                let op_s = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Pow => "**",
                    BinOp::Gt => ">",
                    BinOp::Lt => "<",
                    BinOp::GtEq => ">=",
                    BinOp::LtEq => "<=",
                    BinOp::Eq => "==",
                    BinOp::NotEq => "!=",
                    _ => "?",
                };
                format!("({} {} {})", expr_to_string(left), op_s, expr_to_string(right))
            }
            ExprKind::UnaryOp { op: UnaryOp::Neg, operand } => {
                format!("(-{})", expr_to_string(operand))
            }
            ExprKind::Call { func, args, .. } => {
                let f = expr_to_string(func);
                let a: Vec<String> = args.iter().map(|a| expr_to_string(a)).collect();
                format!("{}({})", f, a.join(", "))
            }
            ExprKind::Member { obj, field } => {
                format!("{}.{}", expr_to_string(obj), field)
            }
            ExprKind::IfExpr { cond, then_expr, else_expr } => {
                format!("({} if {} else {})",
                    expr_to_string(then_expr), expr_to_string(cond), expr_to_string(else_expr))
            }
            _ => "?".into(),
        }
    }

    #[test]
    fn test_diff_constant() {
        let e = float(5.0);
        assert_eq!(diff_str(&e, "x"), "0.0");
    }

    #[test]
    fn test_diff_identity() {
        let e = ident("x");
        assert_eq!(diff_str(&e, "x"), "1.0");
    }

    #[test]
    fn test_diff_other_var() {
        let e = ident("y");
        assert_eq!(diff_str(&e, "x"), "0.0");
    }

    #[test]
    fn test_diff_x_squared() {
        // x * x → x * 1 + x * 1 → 2*x (after simplification, it becomes (x + x))
        let e = binop(BinOp::Mul, ident("x"), ident("x"));
        let result = diff_str(&e, "x");
        assert_eq!(result, "(x + x)");
    }

    #[test]
    fn test_diff_polynomial() {
        // x**2 → 2 * x**1 * 1 → simplified: (2.0 * x)
        let e = binop(BinOp::Pow, ident("x"), float(2.0));
        let result = diff_str(&e, "x");
        assert_eq!(result, "(2.0 * x)");
    }

    #[test]
    fn test_diff_addition() {
        // x + 5.0 → 1 + 0 → 1
        let e = binop(BinOp::Add, ident("x"), float(5.0));
        let result = diff_str(&e, "x");
        assert_eq!(result, "1.0");
    }

    #[test]
    fn test_diff_np_exp() {
        // np.exp(x) → np.exp(x) * 1 → np.exp(x)
        let e = np_call("exp", ident("x"));
        let result = diff_str(&e, "x");
        assert_eq!(result, "np.exp(x)");
    }

    #[test]
    fn test_diff_np_log() {
        // np.log(x) → (1/x) * 1 → (1/x)
        let e = np_call("log", ident("x"));
        let result = diff_str(&e, "x");
        assert_eq!(result, "(1.0 / x)");
    }

    #[test]
    fn test_diff_np_tanh() {
        // np.tanh(x) → (1 - np.tanh(x)**2) * 1 → (1 - np.tanh(x)**2)
        let e = np_call("tanh", ident("x"));
        let result = diff_str(&e, "x");
        assert_eq!(result, "(1.0 - (np.tanh(x) ** 2.0))");
    }

    #[test]
    fn test_diff_np_sqrt() {
        // np.sqrt(x) → 1/(2*np.sqrt(x))
        let e = np_call("sqrt", ident("x"));
        let result = diff_str(&e, "x");
        assert_eq!(result, "(1.0 / (2.0 * np.sqrt(x)))");
    }

    #[test]
    fn test_diff_np_sin() {
        let e = np_call("sin", ident("x"));
        let result = diff_str(&e, "x");
        assert_eq!(result, "np.cos(x)");
    }

    #[test]
    fn test_diff_np_cos() {
        let e = np_call("cos", ident("x"));
        let result = diff_str(&e, "x");
        assert_eq!(result, "(-np.sin(x))");
    }

    #[test]
    fn test_diff_chain_rule() {
        // np.exp(x * x) → np.exp(x*x) * (x + x)
        let x_sq = binop(BinOp::Mul, ident("x"), ident("x"));
        let e = np_call("exp", x_sq);
        let result = diff_str(&e, "x");
        assert_eq!(result, "(np.exp((x * x)) * (x + x))");
    }

    #[test]
    fn test_jacobian_two_params() {
        // f(x, w) = x * w
        // jrow[0] = ∂f/∂x = w
        // jrow[1] = ∂f/∂w = x
        let body = binop(BinOp::Mul, ident("x"), ident("w"));
        let result = jacobian_rows(&body, &["x", "w"]);
        assert!(result.warnings.is_empty());
        assert_eq!(expr_to_string(&result.rows[0]), "w");
        assert_eq!(expr_to_string(&result.rows[1]), "x");
    }

    #[test]
    fn test_simplify_nested_zeros() {
        // 0 * x + x * 0 → 0
        let e = binop(BinOp::Add,
            binop(BinOp::Mul, float(0.0), ident("x")),
            binop(BinOp::Mul, ident("x"), float(0.0)),
        );
        let s = simplify(&e);
        assert_eq!(expr_to_string(&s), "0.0");
    }

    #[test]
    fn test_diff_ternary() {
        // (x if x > 0 else 0.0)  →  (1 if x > 0 else 0)
        let e = Expr {
            kind: ExprKind::IfExpr {
                cond: Box::new(binop(BinOp::Gt, ident("x"), float(0.0))),
                then_expr: Box::new(ident("x")),
                else_expr: Box::new(float(0.0)),
            },
            span: span(),
        };
        let result = diff_str(&e, "x");
        assert_eq!(result, "(1.0 if (x > 0.0) else 0.0)");
    }

    #[test]
    fn test_warning_unknown_call() {
        // foo(x) — unknown function referencing x → should warn
        let e = Expr {
            kind: ExprKind::Call {
                func: Box::new(ident("foo")),
                args: vec![ident("x")],
                kwargs: vec![],
            },
            span: span(),
        };
        let mut warnings = Vec::new();
        let d = differentiate(&e, "x", &mut warnings);
        assert!(is_zero(&simplify(&d)));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("foo"));
        assert!(warnings[0].contains("@backward"));
    }

    #[test]
    fn test_warning_unknown_np_func() {
        // np.sigmoid(x) — unknown np function → should warn
        let e = mk_np_call("sigmoid", ident("x"), span());
        let mut warnings = Vec::new();
        let d = differentiate(&e, "x", &mut warnings);
        assert!(is_zero(&simplify(&d)));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("np.sigmoid"));
    }

    #[test]
    fn test_warning_indexing() {
        // arr[x] — indexing with var → should warn
        let e = Expr {
            kind: ExprKind::Index {
                obj: Box::new(ident("arr")),
                index: Box::new(ident("x")),
            },
            span: span(),
        };
        let mut warnings = Vec::new();
        let d = differentiate(&e, "x", &mut warnings);
        assert!(is_zero(&simplify(&d)));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("indexing"));
    }

    #[test]
    fn test_no_warning_when_var_not_referenced() {
        // foo(y) — unknown function but doesn't reference x → no warning
        let e = Expr {
            kind: ExprKind::Call {
                func: Box::new(ident("foo")),
                args: vec![ident("y")],
                kwargs: vec![],
            },
            span: span(),
        };
        let mut warnings = Vec::new();
        differentiate(&e, "x", &mut warnings);
        assert!(warnings.is_empty());
    }
}
