//! Parser for dx (Python superset).
//!
//! Consumes tokens from the Lexer and produces UIR (Untyped IR).
//! Handles Python syntax + dx extensions:
//! - `perform expr` — effect operations
//! - `d expr / d var` — derivative (soft keyword)
//! - `Tensor[m, n]` in type annotations
//! - `@effect`, `@handler`, `@smooth_primitive` decorators

use dx_ir::Span;
use dx_ir::uir::*;
use crate::lexer::{Token, TokenKind};

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    pending_stmts: Vec<Stmt>,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0, pending_stmts: Vec::new() }
    }

    pub fn parse_type_annot_fragment(&mut self) -> TypeAnnot {
        self.parse_type_annot()
    }

    pub fn parse_type_annot_fragment_complete(&mut self) -> Option<TypeAnnot> {
        let annot = self.parse_type_annot();
        self.skip_newlines();
        if self.current().kind == TokenKind::Eof {
            Some(annot)
        } else {
            None
        }
    }

    pub fn parse_module(&mut self) -> Module {
        let mut stmts = Vec::new();
        self.skip_module_trivia();
        while !self.at_end() || !self.pending_stmts.is_empty() {
            if let Some(stmt) = self.parse_stmt() {
                stmts.push(stmt);
            }
            self.skip_module_trivia();
        }
        let span = if stmts.is_empty() {
            Span::dummy()
        } else {
            stmts.first().unwrap().span.merge(stmts.last().unwrap().span)
        };
        Module { stmts, span }
    }

    // ── Statements ──

    fn parse_stmt(&mut self) -> Option<Stmt> {
        if let Some(stmt) = self.pending_stmts.pop() {
            return Some(stmt);
        }
        self.skip_newlines();
        if self.at_end() { return None; }

        let span = self.current().span;

        // Soft keyword: type Alias = expr (PEP 695)
        if self.current().kind == TokenKind::Ident && self.current().text == "type" {
            // Peek: `type Name ...` where Name is an identifier
            if self.pos + 1 < self.tokens.len() && self.tokens[self.pos + 1].kind == TokenKind::Ident {
                self.advance(); // consume 'type'
                let name = self.expect_ident().unwrap_or_default();
                // Optional type params: type Alias[T] = ...
                let type_params = self.parse_type_statement_params();
                self.expect(TokenKind::Assign);
                let value = self.parse_expr();
                // Emit with synthetic TypeAlias annotation so the checker
                // knows this is a `type` statement (PEP 695)
                let type_annot = if type_params.is_empty() {
                    dx_ir::uir::TypeAnnot {
                        kind: dx_ir::uir::TypeAnnotKind::Named("__TypeStatement".to_string()),
                        span,
                    }
                } else {
                    dx_ir::uir::TypeAnnot {
                        kind: dx_ir::uir::TypeAnnotKind::Subscript {
                            name: "__TypeStatement".to_string(),
                            args: type_params,
                        },
                        span,
                    }
                };
                return Some(Stmt {
                    kind: StmtKind::Assign {
                        target: Pattern::Name(name, span),
                        type_annot: Some(type_annot),
                        value,
                    },
                    span,
                });
            }
        }

        // Soft keyword: match subject: (Python 3.10+)
        if self.current().kind == TokenKind::Ident && self.current().text == "match" {
            if let Some(m) = self.try_parse_match() {
                return Some(m);
            }
        }

        // Soft keyword: instance ClassName(TypeArg):
        if self.current().kind == TokenKind::Ident && self.current().text == "instance" {
            if let Some(inst) = self.try_parse_instance() {
                return Some(inst);
            }
        }

        match self.current().kind {
            TokenKind::Def => self.parse_func_def(),
            TokenKind::Async => {
                // async def / async for / async with
                let next = if self.pos + 1 < self.tokens.len() {
                    self.tokens[self.pos + 1].kind
                } else {
                    TokenKind::Eof
                };
                match next {
                    TokenKind::For => { self.advance(); self.parse_for_inner(true) }
                    TokenKind::With => { self.advance(); self.parse_with_inner(true) }
                    _ => self.parse_func_def(),
                }
            }
            TokenKind::Class => self.parse_class_def(),
            TokenKind::Return => self.parse_return(),
            TokenKind::If => self.parse_if(),
            TokenKind::While => self.parse_while(),
            TokenKind::For => self.parse_for_inner(false),
            TokenKind::With => self.parse_with_inner(false),
            TokenKind::Import => self.parse_import(),
            TokenKind::From => self.parse_from_import(),
            TokenKind::Pass => { self.advance(); Some(Stmt { kind: StmtKind::Pass, span }) }
            TokenKind::Break => { self.advance(); Some(Stmt { kind: StmtKind::Break, span }) }
            TokenKind::Continue => { self.advance(); Some(Stmt { kind: StmtKind::Continue, span }) }
            TokenKind::Try => self.parse_try(),
            TokenKind::Raise => self.parse_raise(),
            TokenKind::At => self.parse_decorated(),
            TokenKind::Rewrite => self.parse_rewrite(),
            TokenKind::Comptime => self.parse_comptime(),
            TokenKind::Global => self.parse_global(),
            TokenKind::Nonlocal => self.parse_nonlocal(),
            TokenKind::Del => self.parse_del(),
            TokenKind::Assert => self.parse_assert(),
            _ => self.parse_expr_or_assign(),
        }
    }

    fn parse_func_def(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        let is_async = if self.check(TokenKind::Async) { self.advance(); true } else { false };
        self.expect(TokenKind::Def)?;
        let name = self.expect_ident()?;

        // Optional type params: def f[T, U](...)
        let type_param_annots = self.parse_type_param_annots();
        let type_params = Self::type_param_names_from_annots(&type_param_annots);

        self.expect(TokenKind::LParen)?;
        let (params, uses_positional_only_syntax) = self.parse_param_list();
        self.expect(TokenKind::RParen)?;
        while self.check(TokenKind::Newline) || self.check(TokenKind::Indent) || self.check(TokenKind::Dedent) {
            self.advance();
        }

        let return_type = if self.check(TokenKind::Arrow) {
            self.advance();
            Some(self.parse_type_annot())
        } else {
            None
        };

        // Optional: where Eq(a), Show(b)
        let constraints = if self.check(TokenKind::Where) {
            self.advance();
            self.parse_constraints()
        } else {
            vec![]
        };
        while self.check(TokenKind::Newline) || self.check(TokenKind::Indent) || self.check(TokenKind::Dedent) {
            self.advance();
        }

        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();

        Some(Stmt {
            kind: StmtKind::FunDef(FunDef {
                name,
                type_params,
                type_param_annots,
                params,
                uses_positional_only_syntax,
                return_type,
                constraints,
                body,
                is_async,
                span,
            }),
            span,
        })
    }

    /// `rewrite func_name(params) for target: body`
    fn parse_rewrite(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.expect(TokenKind::Rewrite)?;
        let func_name = self.expect_ident()?;

        self.expect(TokenKind::LParen)?;
        let (params, _) = self.parse_param_list();
        self.expect(TokenKind::RParen)?;

        // expect 'for'
        if !self.check(TokenKind::For) {
            return None;
        }
        self.advance();

        let target = self.expect_ident()?;

        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();

        Some(Stmt {
            kind: StmtKind::Rewrite(RewriteDef {
                func_name,
                params,
                target,
                body,
                span,
            }),
            span,
        })
    }

    /// `comptime if EXPR: body [elif EXPR: body] [else: body]`
    fn parse_comptime(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.expect(TokenKind::Comptime)?;

        // Currently only `comptime if` is supported
        if !self.check(TokenKind::If) {
            return None;
        }
        self.advance();

        let mut branches = Vec::new();

        // first branch
        let cond = self.parse_expr();
        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();
        branches.push((cond, body));

        // elif*
        while self.check(TokenKind::Elif) {
            self.advance();
            let cond = self.parse_expr();
            self.expect(TokenKind::Colon)?;
            let body = self.parse_block();
            branches.push((cond, body));
        }

        // else?
        let else_body = if self.check(TokenKind::Else) {
            self.advance();
            self.expect(TokenKind::Colon)?;
            Some(self.parse_block())
        } else {
            None
        };

        Some(Stmt { kind: StmtKind::ComptimeIf { branches, else_body }, span })
    }

    fn parse_class_def(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.expect(TokenKind::Class)?;
        let name = self.expect_ident()?;

        let type_param_annots = self.parse_type_param_annots();
        let type_params = Self::type_param_names_from_annots(&type_param_annots);

        let mut bases = Vec::new();
        if self.check(TokenKind::LParen) {
            self.advance();
            while !self.check(TokenKind::RParen) && !self.at_end() {
                bases.push(self.parse_expr());
                if self.check(TokenKind::Comma) { self.advance(); }
            }
            self.expect(TokenKind::RParen)?;
        }

        // Detect type class: class Show(a) where 'a' is a single lowercase letter
        if bases.len() == 1 {
            if let ExprKind::Ident(ref param) = bases[0].kind {
                if param.len() == 1 && param.chars().next().unwrap().is_ascii_lowercase() {
                    return self.parse_type_class_body(name, param.clone(), span);
                }
            }
        }

        // Detect value object: class Meters(float): ...
        let kind = if bases.len() == 1 {
            if let ExprKind::Ident(ref base_name) = bases[0].kind {
                match base_name.as_str() {
                    "int" | "float" | "str" | "bool" | "bytes" => {
                        ClassKind::ValueObject(TypeAnnot {
                            kind: TypeAnnotKind::Named(base_name.clone()),
                            span: bases[0].span,
                        })
                    }
                    _ => ClassKind::Regular,
                }
            } else {
                ClassKind::Regular
            }
        } else {
            ClassKind::Regular
        };

        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();

        Some(Stmt {
            kind: StmtKind::ClassDef(ClassDef {
                name,
                type_params,
                type_param_annots,
                bases,
                body,
                kind,
                span,
            }),
            span,
        })
    }

    /// Parse the body of a type class declaration after `class Name(param)`.
    /// Method signatures are `def method(params) -> ret: ...`
    fn parse_type_class_body(&mut self, name: String, type_param: String, span: Span) -> Option<Stmt> {
        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();
        let mut methods = Vec::new();
        for stmt in &body {
            if let StmtKind::FunDef(fun) = &stmt.kind {
                methods.push(TypeClassMethodSig {
                    name: fun.name.clone(),
                    params: fun.params.clone(),
                    return_type: fun.return_type.clone(),
                    span: fun.span,
                });
            }
        }
        Some(Stmt {
            kind: StmtKind::TypeClassDef(TypeClassDef { name, type_param, methods, span }),
            span,
        })
    }

    /// Try to parse `instance ClassName(TypeArg): body`
    fn try_parse_instance(&mut self) -> Option<Stmt> {
        let saved = self.pos;
        let span = self.current().span;
        self.advance(); // skip 'instance'

        // Expect: ClassName
        let class_name = match self.current().kind {
            TokenKind::Ident => { let n = self.current().text.clone(); self.advance(); n }
            _ => { self.pos = saved; return None; }
        };

        // Expect: (TypeArg)
        if !self.check(TokenKind::LParen) { self.pos = saved; return None; }
        self.advance();
        let type_arg = match self.current().kind {
            TokenKind::Ident => { let n = self.current().text.clone(); self.advance(); n }
            _ => { self.pos = saved; return None; }
        };
        if !self.check(TokenKind::RParen) { self.pos = saved; return None; }
        self.advance();

        // Expect: colon + block
        if !self.check(TokenKind::Colon) { self.pos = saved; return None; }
        self.advance();
        let body_stmts = self.parse_block();

        let mut methods = Vec::new();
        for stmt in body_stmts {
            if let StmtKind::FunDef(fun) = stmt.kind {
                methods.push(fun);
            }
        }

        Some(Stmt {
            kind: StmtKind::InstanceDef(InstanceDef { class_name, type_arg, methods, span }),
            span,
        })
    }

    fn parse_return(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance(); // skip 'return'
        let value = if self.check(TokenKind::Newline) || self.at_end() {
            None
        } else {
            Some(self.parse_expr())
        };
        Some(Stmt { kind: StmtKind::Return(value), span })
    }

    fn parse_if(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        let mut branches = Vec::new();

        // if
        self.advance();
        let cond = self.parse_expr();
        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();
        branches.push((cond, body));

        // elif*
        while self.check(TokenKind::Elif) {
            self.advance();
            let cond = self.parse_expr();
            self.expect(TokenKind::Colon)?;
            let body = self.parse_block();
            branches.push((cond, body));
        }

        // else?
        let else_body = if self.check(TokenKind::Else) {
            self.advance();
            self.expect(TokenKind::Colon)?;
            Some(self.parse_block())
        } else {
            None
        };

        Some(Stmt { kind: StmtKind::If { branches, else_body }, span })
    }

    fn parse_try(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance(); // consume 'try'
        self.expect(TokenKind::Colon)?;
        let try_body = self.parse_block();

        // except handlers
        let mut except_handlers = Vec::new();
        while self.check(TokenKind::Except) {
            let handler_span = self.current().span;
            self.advance(); // consume 'except'

            // Optional exception type
            let exception_type = if !self.check(TokenKind::Colon) {
                // Parse exception type (could be `Exception` or `(TypeError, ValueError)`)
                if self.check(TokenKind::Star) {
                    // except* for ExceptionGroups — parse as starred expr
                    self.advance();
                    Some(self.parse_expr())
                } else {
                    Some(self.parse_expr())
                }
            } else {
                None
            };

            // Optional 'as name'
            let name = if self.check(TokenKind::As) {
                self.advance();
                Some(self.expect_ident().unwrap_or_default())
            } else {
                None
            };

            self.expect(TokenKind::Colon)?;
            let body = self.parse_block();
            except_handlers.push(ExceptHandler {
                exception_type,
                name,
                body,
                span: handler_span,
            });
        }

        // Optional else clause
        let else_body = if self.check(TokenKind::Else) {
            self.advance();
            self.expect(TokenKind::Colon)?;
            Some(self.parse_block())
        } else {
            None
        };

        // Optional finally clause
        let finally_body = if self.check(TokenKind::Finally) {
            self.advance();
            self.expect(TokenKind::Colon)?;
            Some(self.parse_block())
        } else {
            None
        };

        Some(Stmt {
            kind: StmtKind::Try { try_body, except_handlers, else_body, finally_body },
            span,
        })
    }

    fn parse_raise(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance(); // consume 'raise'

        // Bare 'raise' (re-raise)
        if self.check(TokenKind::Newline) || self.check(TokenKind::Eof) {
            return Some(Stmt { kind: StmtKind::Raise { exception: None, cause: None }, span });
        }

        let exception = self.parse_expr();

        // Optional 'from cause'
        let cause = if self.check(TokenKind::From) {
            self.advance();
            Some(self.parse_expr())
        } else {
            None
        };

        Some(Stmt { kind: StmtKind::Raise { exception: Some(exception), cause }, span })
    }

    fn parse_global(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        let mut names = vec![self.expect_ident()?];
        while self.check(TokenKind::Comma) {
            self.advance();
            names.push(self.expect_ident()?);
        }
        Some(Stmt { kind: StmtKind::Global(names), span })
    }

    fn parse_nonlocal(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        let mut names = vec![self.expect_ident()?];
        while self.check(TokenKind::Comma) {
            self.advance();
            names.push(self.expect_ident()?);
        }
        Some(Stmt { kind: StmtKind::Nonlocal(names), span })
    }

    fn parse_del(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        let mut targets = vec![self.parse_expr()];
        while self.check(TokenKind::Comma) {
            self.advance();
            targets.push(self.parse_expr());
        }
        Some(Stmt { kind: StmtKind::Delete(targets), span })
    }

    fn parse_assert(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        let test = self.parse_expr();
        let msg = if self.check(TokenKind::Comma) {
            self.advance();
            Some(self.parse_expr())
        } else {
            None
        };
        Some(Stmt { kind: StmtKind::Assert { test, msg }, span })
    }

    fn parse_while(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        let cond = self.parse_expr();
        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();
        let else_body = if self.check(TokenKind::Else) {
            self.advance();
            self.expect(TokenKind::Colon)?;
            Some(self.parse_block())
        } else {
            None
        };
        Some(Stmt { kind: StmtKind::While { cond, body, else_body }, span })
    }

    fn parse_for_inner(&mut self, is_async: bool) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        let target = self.parse_pattern();
        self.expect(TokenKind::In)?;
        let iter = self.parse_expr();
        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();
        let else_body = if self.check(TokenKind::Else) {
            self.advance();
            self.expect(TokenKind::Colon)?;
            Some(self.parse_block())
        } else {
            None
        };
        Some(Stmt { kind: StmtKind::For { target, iter, body, else_body, is_async }, span })
    }

    fn try_parse_match(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        let saved = self.pos;

        self.advance(); // skip 'match'

        // Parse subject expression
        let subject = self.parse_expr();

        // Must be followed by ':'
        if !self.check(TokenKind::Colon) {
            self.pos = saved;
            return None;
        }
        self.advance(); // skip ':'

        // Must have an indented block with 'case'
        if !self.check(TokenKind::Newline) && !self.check(TokenKind::Indent) {
            // Check if next meaningful token is 'case'
        }
        self.skip_newlines();
        if !self.check(TokenKind::Indent) {
            self.pos = saved;
            return None;
        }
        self.advance(); // skip INDENT

        // First token in block must be 'case'
        self.skip_newlines();
        if !(self.current().kind == TokenKind::Ident && self.current().text == "case") {
            self.pos = saved;
            return None;
        }

        // Parse case arms
        let mut arms = Vec::new();
        while self.current().kind == TokenKind::Ident && self.current().text == "case" {
            let arm_span = self.current().span;
            self.advance(); // skip 'case'

            // Parse pattern as expression (handles literals, captures, OR, class, sequence, etc.)
            let pattern = self.parse_match_pattern();

            // Optional guard: 'if expr'
            let guard = if self.check(TokenKind::If) {
                self.advance();
                Some(self.parse_expr())
            } else {
                None
            };

            self.expect(TokenKind::Colon);
            let body = self.parse_block();

            arms.push(MatchArm { pattern, guard, body, span: arm_span });
            self.skip_newlines();
        }

        // Consume DEDENT
        if self.check(TokenKind::Dedent) {
            self.advance();
        }

        Some(Stmt { kind: StmtKind::Match { subject, arms }, span })
    }

    /// Parse a match pattern. Patterns are syntactically similar to expressions,
    /// but we use parse_or (not parse_expr) to avoid consuming `if` as ternary.
    /// `|` is parsed as BitOr which emits back as `|` — correct for OR patterns.
    /// Commas create tuple patterns: `case x, y:` or `case x, str():`
    fn parse_match_pattern(&mut self) -> Expr {
        let first = self.parse_or();
        if self.check(TokenKind::Comma) {
            let span = first.span;
            let mut elts = vec![first];
            while self.check(TokenKind::Comma) {
                self.advance();
                if self.check(TokenKind::Colon) || self.check(TokenKind::If) { break; }
                elts.push(self.parse_or());
            }
            Expr { kind: ExprKind::Tuple(elts), span }
        } else {
            first
        }
    }

    fn parse_with_inner(&mut self, is_async: bool) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        // Check for `with multi expr:` — multi-shot CPS handler
        let multi = self.current().kind == TokenKind::Ident && self.current().text == "multi";
        if multi {
            self.advance();
        }
        let mut items = Vec::new();
        let parenthesized = self.check(TokenKind::LParen);
        if parenthesized {
            self.advance();
            self.skip_newlines();
        }
        loop {
            let context = self.parse_expr();
            let name = if self.check(TokenKind::As) {
                self.advance();
                Some(self.parse_pattern())
            } else {
                None
            };
            items.push((context, name));
            self.skip_newlines();
            if !self.check(TokenKind::Comma) {
                break;
            }
            self.advance();
            self.skip_newlines();
            if parenthesized && self.check(TokenKind::RParen) {
                break;
            }
        }
        if parenthesized {
            self.skip_newlines();
            self.expect(TokenKind::RParen)?;
        }
        self.expect(TokenKind::Colon)?;
        let body = self.parse_block();
        let mut nested_body = body;
        for (idx, (context, name)) in items.into_iter().enumerate().rev() {
            nested_body = vec![Stmt {
                kind: StmtKind::With {
                    context,
                    name,
                    body: nested_body,
                    multi: multi && idx == 0,
                    is_async,
                },
                span,
            }];
        }
        nested_body.into_iter().next()
    }

    fn parse_import(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance();
        let mut path = vec![self.expect_ident()?];
        while self.check(TokenKind::Dot) {
            self.advance();
            path.push(self.expect_ident()?);
        }
        let alias = if self.check(TokenKind::As) {
            self.advance();
            Some(self.expect_ident()?)
        } else {
            None
        };
        Some(Stmt {
            kind: StmtKind::Import(Import {
                kind: ImportKind::Module { path, alias },
                span,
            }),
            span,
        })
    }

    fn parse_from_import(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        self.advance(); // from
        let mut path = Vec::new();
        while self.check(TokenKind::Dot) {
            self.advance();
        }
        path.push(self.expect_ident()?);
        while self.check(TokenKind::Dot) {
            self.advance();
            if self.check(TokenKind::Import) {
                break;
            }
            path.push(self.expect_ident()?);
        }
        self.expect(TokenKind::Import)?;

        if self.check(TokenKind::Star) {
            self.advance();
            return Some(Stmt {
                kind: StmtKind::Import(Import {
                    kind: ImportKind::Star { path },
                    span,
                }),
                span,
            });
        }

        // Handle parenthesized imports: from typing import (\n    A,\n    B,\n)
        let paren = self.check(TokenKind::LParen);
        if paren { self.advance(); }

        let mut names = Vec::new();
        loop {
            self.skip_newlines();
            if paren && self.check(TokenKind::RParen) { break; }
            if self.at_end() { break; }
            let name = match self.expect_ident() {
                Some(n) => n,
                None => break,
            };
            let alias = if self.check(TokenKind::As) {
                self.advance();
                Some(self.expect_ident()?)
            } else {
                None
            };
            names.push((name, alias));
            if !self.check(TokenKind::Comma) { break; }
            self.advance();
        }

        if paren { self.skip_newlines(); self.expect(TokenKind::RParen); }
        Some(Stmt {
            kind: StmtKind::Import(Import {
                kind: ImportKind::From { path, names },
                span,
            }),
            span,
        })
    }

    fn parse_decorated(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        let mut decorators = Vec::new();
        while self.check(TokenKind::At) {
            self.advance();
            decorators.push(self.parse_expr());
            self.skip_newlines();
        }
        let inner = self.parse_stmt()?;
        Some(Stmt {
            kind: StmtKind::Decorated {
                decorators,
                inner: Box::new(inner),
            },
            span,
        })
    }

    fn parse_expr_or_assign(&mut self) -> Option<Stmt> {
        let span = self.current().span;
        let expr = self.parse_expr();

        // Tuple unpacking: `x, y = expr` or `x, y, z = expr`
        if self.check(TokenKind::Comma) {
            let mut elts = vec![expr.clone()];
            while self.check(TokenKind::Comma) {
                self.advance();
                if self.check(TokenKind::Assign) { break; }
                if self.at_end() || self.check(TokenKind::Newline) { break; }
                elts.push(self.parse_expr());
            }
            if self.check(TokenKind::Assign) {
                self.advance();
                let value = self.parse_expr();
                let tuple_target = Expr { kind: ExprKind::Tuple(elts), span };
                return Some(Stmt {
                    kind: StmtKind::Reassign { target: tuple_target, value },
                    span,
                });
            }
            // Not an assignment — emit as expression statement (tuple expression)
            let tuple_expr = Expr { kind: ExprKind::Tuple(elts), span };
            return Some(Stmt { kind: StmtKind::Expr(tuple_expr), span });
        }

        // Check for type annotation: `x: Type = value`, `obj.attr: Type = value`, or `x: Type`
        if self.check(TokenKind::Colon) {
            self.advance();
            let type_annot = self.parse_type_annot();
            if self.check(TokenKind::Assign) {
                self.advance();
                let value = self.parse_expr();
                if let ExprKind::Ident(n) = expr.kind {
                    return Some(Stmt {
                        kind: StmtKind::Assign {
                            target: Pattern::Name(n, span),
                            type_annot: Some(type_annot),
                            value,
                        },
                        span,
                    });
                }
                return Some(Stmt {
                    kind: StmtKind::AnnReassign {
                        target: expr,
                        type_annot,
                        value,
                    },
                    span,
                });
            }
            // Annotation without assignment: `x: int` → bind name with annotated type.
            if let ExprKind::Ident(n) = expr.kind {
                return Some(Stmt {
                    kind: StmtKind::Assign {
                        target: Pattern::Name(n, span),
                        type_annot: Some(type_annot),
                        value: Expr { kind: ExprKind::None, span },
                    },
                    span,
                });
            }
            return Some(Stmt {
                kind: StmtKind::Expr(expr),
                span,
            });
        }

        // `x = value`
        if self.check(TokenKind::Assign) {
            let mut targets = vec![expr];
            loop {
                self.advance();
                let value = self.parse_expr();
                if self.check(TokenKind::Assign) {
                    targets.push(value);
                    continue;
                }
                return Some(self.lower_assignment_chain(targets, value));
            }
        }

        // Augmented assignment: +=, -=, etc.
        if self.is_augmented_assign() {
            let op = self.augmented_assign_op();
            self.advance();
            let value = self.parse_expr();
            // Desugar: x += v → x = x + v
            let bin = Expr {
                kind: ExprKind::BinOp {
                    op,
                    left: Box::new(Expr { kind: expr.kind.clone(), span: expr.span }),
                    right: Box::new(value),
                },
                span: expr.span,
            };
            return Some(Stmt {
                kind: StmtKind::Reassign { target: expr, value: bin },
                span,
            });
        }

        Some(Stmt { kind: StmtKind::Expr(expr), span })
    }

    fn lower_assignment_chain(&mut self, targets: Vec<Expr>, value: Expr) -> Stmt {
        let mut current_value = value;
        let mut emitted = Vec::with_capacity(targets.len());

        for target in targets.into_iter().rev() {
            let span = target.span;
            let stmt = match &target.kind {
                ExprKind::Ident(name) => Stmt {
                    kind: StmtKind::Assign {
                        target: Pattern::Name(name.clone(), span),
                        type_annot: None,
                        value: current_value.clone(),
                    },
                    span,
                },
                _ => Stmt {
                    kind: StmtKind::Reassign {
                        target: target.clone(),
                        value: current_value.clone(),
                    },
                    span,
                },
            };
            emitted.push(stmt);
            current_value = Expr { kind: target.kind, span };
        }

        let first = emitted.remove(0);
        self.pending_stmts.extend(emitted.into_iter().rev());
        first
    }

    fn is_augmented_assign(&self) -> bool {
        matches!(self.current().kind,
            TokenKind::PlusAssign | TokenKind::MinusAssign | TokenKind::StarAssign |
            TokenKind::SlashAssign | TokenKind::DoubleSlashAssign | TokenKind::PercentAssign |
            TokenKind::DoubleStarAssign | TokenKind::AtAssign)
    }

    fn augmented_assign_op(&self) -> BinOp {
        match self.current().kind {
            TokenKind::PlusAssign => BinOp::Add,
            TokenKind::MinusAssign => BinOp::Sub,
            TokenKind::StarAssign => BinOp::Mul,
            TokenKind::SlashAssign => BinOp::Div,
            TokenKind::DoubleSlashAssign => BinOp::FloorDiv,
            TokenKind::PercentAssign => BinOp::Mod,
            TokenKind::DoubleStarAssign => BinOp::Pow,
            TokenKind::AtAssign => BinOp::MatMul,
            _ => unreachable!(),
        }
    }

    // ── Expressions (Pratt parsing) ──

    fn parse_expr(&mut self) -> Expr {
        let expr = self.parse_ternary();
        // Walrus operator: name := value
        if self.check(TokenKind::ColonAssign) {
            if let ExprKind::Ident(name) = &expr.kind {
                let name = name.clone();
                self.advance();
                let value = self.parse_expr();
                let span = expr.span.merge(value.span);
                return Expr { kind: ExprKind::Walrus { target: name, value: Box::new(value) }, span };
            }
        }
        expr
    }

    fn parse_ternary(&mut self) -> Expr {
        let expr = self.parse_or();
        if self.check(TokenKind::If) {
            self.advance();
            let cond = self.parse_or();
            self.expect(TokenKind::Else);
            let else_expr = self.parse_ternary();
            return Expr {
                span: expr.span.merge(else_expr.span),
                kind: ExprKind::IfExpr {
                    cond: Box::new(cond),
                    then_expr: Box::new(expr),
                    else_expr: Box::new(else_expr),
                },
            };
        }
        expr
    }

    fn parse_or(&mut self) -> Expr {
        let mut left = self.parse_and();
        self.skip_expr_comments();
        while self.check(TokenKind::Or) {
            self.advance();
            let right = self.parse_and();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op: BinOp::Or, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_and(&mut self) -> Expr {
        let mut left = self.parse_not();
        self.skip_expr_comments();
        while self.check(TokenKind::And) {
            self.advance();
            let right = self.parse_not();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op: BinOp::And, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_not(&mut self) -> Expr {
        if self.check(TokenKind::Not) {
            let span = self.current().span;
            self.advance();
            let operand = self.parse_not();
            return Expr { kind: ExprKind::UnaryOp { op: UnaryOp::Not, operand: Box::new(operand) }, span };
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Expr {
        let mut left = self.parse_bitor();
        self.skip_expr_comments();
        loop {
            let op = match self.current().kind {
                TokenKind::Eq => BinOp::Eq,
                TokenKind::NotEq => BinOp::NotEq,
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::LtEq => BinOp::LtEq,
                TokenKind::GtEq => BinOp::GtEq,
                TokenKind::In => BinOp::In,
                TokenKind::Is => BinOp::Is,
                TokenKind::Not => {
                    // `not in`
                    let saved = self.pos;
                    self.advance();
                    if self.check(TokenKind::In) {
                        self.advance();
                        let right = self.parse_bitor();
                        let span = left.span.merge(right.span);
                        left = Expr { kind: ExprKind::BinOp { op: BinOp::NotIn, left: Box::new(left), right: Box::new(right) }, span };
                        continue;
                    }
                    self.pos = saved;
                    break;
                }
                _ => break,
            };
            self.advance();
            // `is not`
            let op = if op == BinOp::Is && self.check(TokenKind::Not) {
                self.advance();
                BinOp::IsNot
            } else {
                op
            };
            let right = self.parse_bitor();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_bitor(&mut self) -> Expr {
        let mut left = self.parse_bitxor();
        self.skip_expr_comments();
        while self.check(TokenKind::Pipe) {
            self.advance();
            let right = self.parse_bitxor();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op: BinOp::BitOr, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_bitxor(&mut self) -> Expr {
        let mut left = self.parse_bitand();
        self.skip_expr_comments();
        while self.check(TokenKind::Caret) {
            self.advance();
            let right = self.parse_bitand();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op: BinOp::BitXor, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_bitand(&mut self) -> Expr {
        let mut left = self.parse_shift();
        self.skip_expr_comments();
        while self.check(TokenKind::Amp) {
            self.advance();
            let right = self.parse_shift();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op: BinOp::BitAnd, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_shift(&mut self) -> Expr {
        let mut left = self.parse_add();
        self.skip_expr_comments();
        while self.check(TokenKind::LShift) || self.check(TokenKind::RShift) {
            let op = if self.check(TokenKind::LShift) { BinOp::LShift } else { BinOp::RShift };
            self.advance();
            let right = self.parse_add();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_add(&mut self) -> Expr {
        let mut left = self.parse_mul();
        self.skip_expr_comments();
        while self.check(TokenKind::Plus) || self.check(TokenKind::Minus) {
            let op = if self.check(TokenKind::Plus) { BinOp::Add } else { BinOp::Sub };
            self.advance();
            let right = self.parse_mul();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_mul(&mut self) -> Expr {
        let mut left = self.parse_unary();
        self.skip_expr_comments();
        loop {
            let op = match self.current().kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::DoubleSlash => BinOp::FloorDiv,
                TokenKind::Percent => BinOp::Mod,
                TokenKind::At => BinOp::MatMul,
                _ => break,
            };
            self.advance();
            let right = self.parse_unary();
            let span = left.span.merge(right.span);
            left = Expr { kind: ExprKind::BinOp { op, left: Box::new(left), right: Box::new(right) }, span };
            self.skip_expr_comments();
        }
        left
    }

    fn parse_unary(&mut self) -> Expr {
        let span = self.current().span;
        match self.current().kind {
            TokenKind::Minus => {
                self.advance();
                let operand = self.parse_unary();
                Expr { kind: ExprKind::UnaryOp { op: UnaryOp::Neg, operand: Box::new(operand) }, span }
            }
            TokenKind::Plus => {
                self.advance();
                let operand = self.parse_unary();
                Expr { kind: ExprKind::UnaryOp { op: UnaryOp::Pos, operand: Box::new(operand) }, span }
            }
            TokenKind::Tilde => {
                self.advance();
                let operand = self.parse_unary();
                Expr { kind: ExprKind::UnaryOp { op: UnaryOp::Invert, operand: Box::new(operand) }, span }
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Expr {
        let left = self.parse_await();
        if self.check(TokenKind::DoubleStar) {
            self.advance();
            let right = self.parse_unary(); // right-associative
            let span = left.span.merge(right.span);
            Expr { kind: ExprKind::BinOp { op: BinOp::Pow, left: Box::new(left), right: Box::new(right) }, span }
        } else {
            left
        }
    }

    fn parse_await(&mut self) -> Expr {
        if self.check(TokenKind::Await) {
            let span = self.current().span;
            self.advance();
            let expr = self.parse_unary();
            Expr { kind: ExprKind::Await(Box::new(expr)), span }
        } else {
            self.parse_postfix()
        }
    }

    fn parse_postfix(&mut self) -> Expr {
        let mut left = self.parse_primary();
        loop {
            match self.current().kind {
                TokenKind::Dot => {
                    self.advance();
                    let field = self.expect_ident().unwrap_or_default();
                    let span = left.span.merge(self.prev_span());
                    left = Expr { kind: ExprKind::Member { obj: Box::new(left), field }, span };
                }
                TokenKind::LParen => {
                    self.advance();
                    let (args, kwargs) = self.parse_call_args();
                    let span = left.span.merge(self.prev_span());
                    left = Expr { kind: ExprKind::Call { func: Box::new(left), args, kwargs }, span };
                }
                TokenKind::LBracket => {
                    self.advance();
                    let index = self.parse_subscript_content();
                    self.expect(TokenKind::RBracket);
                    let span = left.span.merge(self.prev_span());
                    left = Expr { kind: ExprKind::Index { obj: Box::new(left), index: Box::new(index) }, span };
                }
                _ => break,
            }
        }
        left
    }

    /// Parse the content inside `[...]` — handles slices, multi-dimensional indexing.
    /// Returns a single Expr (possibly a Tuple for `arr[i, j]` or a Slice for `arr[1:3]`).
    fn parse_subscript_content(&mut self) -> Expr {
        let first = self.parse_slice_item();
        // Multi-dimensional: arr[i, j:k, :]
        if self.current().kind == TokenKind::Comma && self.peek_not_rbracket_after_comma() {
            let span_start = first.span;
            let mut items = vec![first];
            while self.current().kind == TokenKind::Comma {
                self.advance();
                if self.current().kind == TokenKind::RBracket { break; }
                items.push(self.parse_slice_item());
            }
            let span = span_start.merge(items.last().map(|e| e.span).unwrap_or(span_start));
            Expr { kind: ExprKind::Tuple(items), span }
        } else {
            first
        }
    }

    /// Check that after a comma there is still content (not just `]`).
    fn peek_not_rbracket_after_comma(&self) -> bool {
        // Look at next token (after comma)
        if self.pos + 1 < self.tokens.len() {
            self.tokens[self.pos + 1].kind != TokenKind::RBracket
        } else {
            false
        }
    }

    /// Parse a single subscript item: either a slice (`start:stop:step`) or a plain expression.
    fn parse_slice_item(&mut self) -> Expr {
        let span_start = self.current().span;

        // Case: leading colon — `[:stop]`, `[:stop:step]`, `[::]`, `[:]`
        if self.current().kind == TokenKind::Colon {
            return self.parse_slice_rest(None, span_start);
        }

        let expr = self.parse_expr();

        // If followed by colon, it's a slice
        if self.current().kind == TokenKind::Colon {
            return self.parse_slice_rest(Some(expr), span_start);
        }

        // Plain index
        expr
    }

    /// Parse the rest of a slice after the optional start and at a `:` token.
    /// start is already parsed; we're positioned at the first `:`.
    fn parse_slice_rest(&mut self, start: Option<Expr>, span_start: Span) -> Expr {
        // Consume first `:`
        self.advance();

        // Parse optional stop
        let stop = if self.current().kind != TokenKind::Colon
            && self.current().kind != TokenKind::RBracket
            && self.current().kind != TokenKind::Comma
        {
            Some(self.parse_expr())
        } else {
            None
        };

        // Parse optional step (second `:`)
        let step = if self.current().kind == TokenKind::Colon {
            self.advance();
            if self.current().kind != TokenKind::RBracket
                && self.current().kind != TokenKind::Comma
            {
                Some(self.parse_expr())
            } else {
                None
            }
        } else {
            None
        };

        let span = span_start.merge(self.prev_span());
        Expr {
            kind: ExprKind::Slice {
                start: start.map(Box::new),
                stop: stop.map(Box::new),
                step: step.map(Box::new),
            },
            span,
        }
    }

    fn parse_primary(&mut self) -> Expr {
        let span = self.current().span;
        match self.current().kind {
            TokenKind::Int => {
                let text = self.current().text.clone();
                self.advance();
                let val = parse_int(&text);
                Expr { kind: ExprKind::Int(val), span }
            }
            TokenKind::Float => {
                let text = self.current().text.clone();
                self.advance();
                let val: f64 = text.replace('_', "").parse().unwrap_or(0.0);
                Expr { kind: ExprKind::Float(val), span }
            }
            TokenKind::String => {
                let mut val = String::new();
                let mut end_span = span;
                while self.check(TokenKind::String) {
                    val.push_str(&parse_string_literal(&self.current().text));
                    end_span = self.current().span;
                    self.advance();
                }
                Expr { kind: ExprKind::Str(val), span: span.merge(end_span) }
            }
            TokenKind::Bytes => {
                let mut val = Vec::new();
                let mut end_span = span;
                while self.check(TokenKind::Bytes) {
                    val.extend_from_slice(parse_string_literal(&self.current().text).as_bytes());
                    end_span = self.current().span;
                    self.advance();
                }
                Expr { kind: ExprKind::Bytes(val), span: span.merge(end_span) }
            }
            TokenKind::True => { self.advance(); Expr { kind: ExprKind::Bool(true), span } }
            TokenKind::False => { self.advance(); Expr { kind: ExprKind::Bool(false), span } }
            TokenKind::NoneLit => { self.advance(); Expr { kind: ExprKind::None, span } }
            TokenKind::Ellipsis => { self.advance(); Expr { kind: ExprKind::Ellipsis, span } }
            TokenKind::FStringStart => {
                self.advance(); // skip FStringStart
                let mut parts = Vec::new();
                while !self.check(TokenKind::FStringEnd) && !self.at_end() {
                    if self.check(TokenKind::FStringMid) {
                        let text = self.current().text.clone();
                        self.advance();
                        if !text.is_empty() {
                            parts.push(FStringPart::Literal(text));
                        }
                    } else {
                        // Expression part, optionally followed by :format_spec
                        let expr = self.parse_expr();
                        if self.check(TokenKind::FStringFormatSpec) {
                            let spec = self.current().text.clone();
                            self.advance();
                            parts.push(FStringPart::ExprWithSpec(expr, spec));
                        } else {
                            parts.push(FStringPart::Expr(expr));
                        }
                    }
                }
                if self.check(TokenKind::FStringEnd) { self.advance(); }
                Expr { kind: ExprKind::FString(parts), span }
            }
            TokenKind::Ident => {
                let name = self.current().text.clone();
                // Soft keyword: d expr / d var
                if name == "d" {
                    if let Some(deriv) = self.try_parse_derivative() {
                        return deriv;
                    }
                }
                self.advance();
                Expr { kind: ExprKind::Ident(name), span }
            }
            TokenKind::Perform => {
                self.advance();
                let expr = self.parse_postfix();
                Expr { kind: ExprKind::Perform(Box::new(expr)), span }
            }
            TokenKind::Resume => {
                self.advance();
                let expr = self.parse_postfix();
                Expr { kind: ExprKind::Resume(Box::new(expr)), span }
            }
            TokenKind::Lambda => {
                self.advance();
                let params = if self.check(TokenKind::Colon) {
                    Vec::new()
                } else {
                    self.parse_lambda_params()
                };
                self.expect(TokenKind::Colon);
                let body = self.parse_expr();
                Expr { kind: ExprKind::Lambda { params, body: Box::new(body) }, span }
            }
            TokenKind::LParen => {
                self.advance();
                if self.check(TokenKind::RParen) {
                    self.advance();
                    return Expr { kind: ExprKind::Tuple(Vec::new()), span };
                }
                let expr = self.parse_expr();
                if self.check(TokenKind::For) {
                    let generators = self.parse_comprehensions();
                    self.expect(TokenKind::RParen);
                    Expr { kind: ExprKind::ListComp { elt: Box::new(expr), generators }, span }
                } else if self.check(TokenKind::Comma) {
                    // Tuple
                    let mut elements = vec![expr];
                    while self.check(TokenKind::Comma) {
                        self.advance();
                        if self.check(TokenKind::RParen) { break; }
                        elements.push(self.parse_expr());
                    }
                    self.expect(TokenKind::RParen);
                    Expr { kind: ExprKind::Tuple(elements), span }
                } else {
                    self.expect(TokenKind::RParen);
                    expr // just parenthesized expression
                }
            }
            TokenKind::LBracket => {
                self.advance();
                if self.check(TokenKind::RBracket) {
                    self.advance();
                    return Expr { kind: ExprKind::List(Vec::new()), span };
                }
                let first = self.parse_expr();
                // Check for list comprehension
                if self.check(TokenKind::For) {
                    let generators = self.parse_comprehensions();
                    self.expect(TokenKind::RBracket);
                    return Expr { kind: ExprKind::ListComp { elt: Box::new(first), generators }, span };
                }
                let mut elements = vec![first];
                while self.check(TokenKind::Comma) {
                    self.advance();
                    if self.check(TokenKind::RBracket) { break; }
                    elements.push(self.parse_expr());
                }
                self.expect(TokenKind::RBracket);
                Expr { kind: ExprKind::List(elements), span }
            }
            TokenKind::LBrace => {
                self.advance();
                if self.check(TokenKind::RBrace) {
                    self.advance();
                    return Expr { kind: ExprKind::Dict(Vec::new()), span };
                }
                let first = self.parse_expr();
                if self.check(TokenKind::Colon) {
                    // Dict
                    self.advance();
                    let val = self.parse_expr();
                    if self.check(TokenKind::For) {
                        let generators = self.parse_comprehensions();
                        self.expect(TokenKind::RBrace);
                        Expr {
                            kind: ExprKind::DictComp {
                                key: Box::new(first),
                                value: Box::new(val),
                                generators,
                            },
                            span,
                        }
                    } else {
                        let mut pairs = vec![(first, val)];
                        while self.check(TokenKind::Comma) {
                            self.advance();
                            if self.check(TokenKind::RBrace) { break; }
                            let k = self.parse_expr();
                            self.expect(TokenKind::Colon);
                            let v = self.parse_expr();
                            pairs.push((k, v));
                        }
                        self.expect(TokenKind::RBrace);
                        Expr { kind: ExprKind::Dict(pairs), span }
                    }
                } else {
                    // Set
                    let mut elements = vec![first];
                    while self.check(TokenKind::Comma) {
                        self.advance();
                        if self.check(TokenKind::RBrace) { break; }
                        elements.push(self.parse_expr());
                    }
                    self.expect(TokenKind::RBrace);
                    Expr { kind: ExprKind::Set(elements), span }
                }
            }
            TokenKind::Star => {
                self.advance();
                let expr = self.parse_expr();
                Expr { kind: ExprKind::Starred(Box::new(expr)), span }
            }
            TokenKind::Yield => {
                self.advance();
                if self.check(TokenKind::From) {
                    self.advance();
                    let expr = self.parse_expr();
                    Expr { kind: ExprKind::YieldFrom(Box::new(expr)), span }
                } else if self.check(TokenKind::Newline) || self.at_end() {
                    Expr { kind: ExprKind::Yield(None), span }
                } else {
                    let expr = self.parse_expr();
                    Expr { kind: ExprKind::Yield(Some(Box::new(expr))), span }
                }
            }
            _ => {
                // Error recovery
                let text = self.current().text.clone();
                self.advance();
                Expr { kind: ExprKind::Ident(text), span }
            }
        }
    }

    /// Try to parse `d expr / d var` — returns None if not a derivative.
    fn try_parse_derivative(&mut self) -> Option<Expr> {
        let span = self.current().span;
        let saved = self.pos;

        self.advance(); // skip 'd'

        // Parse body expression until we hit `/`
        // Simple heuristic: look for `/ d ident` pattern ahead
        let body = self.parse_expr_until_slash();

        if !self.check(TokenKind::Slash) {
            self.pos = saved;
            return None;
        }
        self.advance(); // skip /

        // Check for `d`
        if !(self.check(TokenKind::Ident) && self.current().text == "d") {
            self.pos = saved;
            return None;
        }
        self.advance(); // skip d

        let wrt = self.parse_postfix();

        Some(Expr {
            kind: ExprKind::Derivative {
                body: Box::new(body),
                wrt: Box::new(wrt),
            },
            span,
        })
    }

    /// Parse expression but stop at `/` at top level (for derivative body).
    fn parse_expr_until_slash(&mut self) -> Expr {
        // For now, just parse a call expression (most common: d loss(w, x, y) / d w)
        self.parse_postfix()
    }

    fn parse_call_args(&mut self) -> (Vec<Expr>, Vec<(String, Expr)>) {
        let mut args = Vec::new();
        let mut kwargs = Vec::new();

        while !self.check(TokenKind::RParen) && !self.at_end() {
            self.skip_newlines();
            if self.check(TokenKind::RParen) { break; }
            // **dict unpacking
            if self.check(TokenKind::DoubleStar) {
                self.advance();
                let value = self.parse_expr();
                kwargs.push(("**".to_string(), value));
            // *list unpacking
            } else if self.check(TokenKind::Star) {
                let star_span = self.current().span;
                self.advance();
                let value = self.parse_expr();
                args.push(Expr {
                    kind: ExprKind::Starred(Box::new(value)),
                    span: star_span,
                });
            // name=value kwarg
            } else if self.check(TokenKind::Ident) && self.peek_is(TokenKind::Assign) {
                let name = self.current().text.clone();
                self.advance(); // name
                self.advance(); // =
                let value = self.parse_expr();
                kwargs.push((name, value));
            } else {
                let expr = self.parse_expr();
                let expr_span = expr.span;
                if self.check(TokenKind::For) {
                    let generators = self.parse_comprehensions();
                    args.push(Expr {
                        kind: ExprKind::ListComp { elt: Box::new(expr), generators },
                        span: expr_span,
                    });
                } else {
                    args.push(expr);
                }
            }
            self.skip_newlines();
            if self.check(TokenKind::Comma) { self.advance(); }
        }
        self.skip_newlines();
        self.expect(TokenKind::RParen);
        (args, kwargs)
    }

    fn parse_comprehensions(&mut self) -> Vec<Comprehension> {
        let mut generators = Vec::new();
        while self.check(TokenKind::For) {
            self.advance();
            let target = self.parse_pattern();
            self.expect(TokenKind::In);
            let iter = self.parse_or(); // don't consume full expr (stop before `if`/`for`)
            let mut conds = Vec::new();
            while self.check(TokenKind::If) {
                self.advance();
                conds.push(self.parse_or());
            }
            generators.push(Comprehension {
                target,
                iter,
                conds,
                is_async: false,
            });
        }
        generators
    }

    // ── Type annotations ──

    fn parse_type_annot(&mut self) -> TypeAnnot {
        let span = self.current().span;

        // Handle union: X | Y
        let mut ty = self.parse_type_primary();
        while self.check(TokenKind::Pipe) {
            self.advance();
            let right = self.parse_type_primary();
            ty = TypeAnnot {
                kind: TypeAnnotKind::Union(vec![ty, right]),
                span,
            };
        }
        ty
    }

    fn parse_type_primary(&mut self) -> TypeAnnot {
        let span = self.current().span;

        if self.check(TokenKind::Int) {
            let text = self.current().text.clone();
            self.advance();
            let val = parse_int(&text).max(0) as u64;
            return TypeAnnot { kind: TypeAnnotKind::NatLit(val), span };
        }

        if self.check(TokenKind::Plus) || self.check(TokenKind::Minus) {
            let is_neg = self.check(TokenKind::Minus);
            self.advance();
            if self.check(TokenKind::Int) {
                let text = self.current().text.clone();
                self.advance();
                let mut val = parse_int(&text);
                if is_neg {
                    val = -val;
                }
                return TypeAnnot { kind: TypeAnnotKind::IntLit(val), span };
            }
            return TypeAnnot { kind: TypeAnnotKind::Invalid, span };
        }

        if self.check(TokenKind::Float) {
            self.advance();
            return TypeAnnot { kind: TypeAnnotKind::Invalid, span };
        }

        if self.check(TokenKind::NoneLit) {
            self.advance();
            return TypeAnnot { kind: TypeAnnotKind::Named("None".to_string()), span };
        }

        if self.check(TokenKind::True) {
            self.advance();
            return TypeAnnot { kind: TypeAnnotKind::Named("True".to_string()), span };
        }

        if self.check(TokenKind::False) {
            self.advance();
            return TypeAnnot { kind: TypeAnnotKind::Named("False".to_string()), span };
        }

        // String annotation: preserve it as a quoted type expression.
        if self.check(TokenKind::String) {
            let text = self.current().text.clone();
            self.advance();
            // Strip surrounding quotes
            let inner = text.trim_matches('"').trim_matches('\'');
            return TypeAnnot { kind: TypeAnnotKind::StringExpr(inner.to_string()), span };
        }

        // Handle `[type, ...]` as a list-of-types (e.g. Callable[[int, str], None])
        if self.check(TokenKind::LBracket) {
            self.advance(); // skip [
            let mut items = Vec::new();
            while !self.check(TokenKind::RBracket) && !self.at_end() {
                items.push(self.parse_type_annot());
                if self.check(TokenKind::Comma) { self.advance(); }
            }
            if self.check(TokenKind::RBracket) { self.advance(); }
            return TypeAnnot { kind: TypeAnnotKind::TypeList(items), span };
        }

        if self.check(TokenKind::LParen) {
            self.advance(); // skip (
            let mut items = Vec::new();
            while !self.check(TokenKind::RParen) && !self.at_end() {
                items.push(self.parse_type_annot());
                if self.check(TokenKind::Comma) { self.advance(); }
            }
            if self.check(TokenKind::RParen) { self.advance(); }
            if items.len() == 1 {
                return items.into_iter().next().unwrap();
            }
            return TypeAnnot { kind: TypeAnnotKind::TypeList(items), span };
        }

        if self.check(TokenKind::Ellipsis) {
            self.advance();
            return TypeAnnot { kind: TypeAnnotKind::Ellipsis, span };
        }

        // Handle `*` in type positions (e.g. `*Ts` — unpacked TypeVarTuple)
        if self.check(TokenKind::Star) {
            self.advance();
            let inner = self.parse_type_primary();
            return TypeAnnot { kind: TypeAnnotKind::Unpack(Box::new(inner)), span };
        }

        // Handle `**` in type positions (e.g. `**P.kwargs`)
        if self.check(TokenKind::DoubleStar) {
            self.advance();
            let _ = self.parse_type_primary();
            return TypeAnnot { kind: TypeAnnotKind::Unknown, span };
        }

        let mut name = match self.expect_ident_strict() {
            Some(n) => n,
            None => {
                // Consume the unexpected token to avoid infinite loops
                self.advance();
                return TypeAnnot { kind: TypeAnnotKind::Unknown, span };
            }
        };
        while self.check(TokenKind::Dot) {
            let save_pos = self.pos;
            self.advance();
            if let Some(suffix) = self.expect_ident() {
                name.push('.');
                name.push_str(&suffix);
            } else {
                self.pos = save_pos;
                break;
            }
        }

        if self.check(TokenKind::LBracket) {
            match name.as_str() {
                // Callable[[param_types], return_type]
                "Callable" => self.parse_callable_annot(span),

                // Union[A, B, C] → Union
                "Union" => {
                    self.advance(); // skip [
                    let mut types = Vec::new();
                    while !self.check(TokenKind::RBracket) && !self.at_end() {
                        types.push(self.parse_type_annot());
                        if self.check(TokenKind::Comma) { self.advance(); }
                    }
                    self.expect(TokenKind::RBracket);
                    TypeAnnot { kind: TypeAnnotKind::Union(types), span }
                }

                // Optional[X] → Optional
                "Optional" => {
                    self.advance(); // skip [
                    let inner = self.parse_type_annot();
                    self.expect(TokenKind::RBracket);
                    TypeAnnot { kind: TypeAnnotKind::Optional(Box::new(inner)), span }
                }

                "Unpack" => {
                    self.advance(); // skip [
                    let inner = self.parse_type_annot();
                    self.expect(TokenKind::RBracket);
                    TypeAnnot { kind: TypeAnnotKind::Unpack(Box::new(inner)), span }
                }

                "Annotated" => {
                    self.advance(); // skip [
                    let mut args = Vec::new();
                    if !self.check(TokenKind::RBracket) && !self.at_end() {
                        let first = self.parse_type_annot();
                        if !self.check(TokenKind::Comma) && !self.check(TokenKind::RBracket) && !self.at_end() {
                            self.skip_invalid_type_arg_tail();
                            args.push(TypeAnnot { kind: TypeAnnotKind::Unknown, span: first.span });
                        } else {
                            args.push(first);
                        }
                        if self.check(TokenKind::Comma) { self.advance(); }
                        while !self.check(TokenKind::RBracket) && !self.at_end() {
                            args.push(self.parse_type_annot());
                            if self.check(TokenKind::Comma) { self.advance(); }
                        }
                    }
                    self.expect(TokenKind::RBracket);
                    TypeAnnot { kind: TypeAnnotKind::Subscript { name, args }, span }
                }

                // Generic subscript: list[T], dict[K, V], Tensor[m, n], etc.
                _ => {
                    self.advance(); // skip [
                    let mut args = Vec::new();
                    while !self.check(TokenKind::RBracket) && !self.at_end() {
                        let arg = self.parse_type_annot();
                        if name == "Literal"
                            && !self.check(TokenKind::Comma)
                            && !self.check(TokenKind::RBracket)
                            && !self.at_end()
                        {
                            self.skip_invalid_type_arg_tail();
                            args.push(TypeAnnot { kind: TypeAnnotKind::Invalid, span: arg.span });
                        } else {
                            args.push(arg);
                        }
                        if self.check(TokenKind::Comma) { self.advance(); }
                    }
                    self.expect(TokenKind::RBracket);
                    TypeAnnot { kind: TypeAnnotKind::Subscript { name, args }, span }
                }
            }
        } else {
            TypeAnnot { kind: TypeAnnotKind::Named(name), span }
        }
    }

    fn skip_invalid_type_arg_tail(&mut self) {
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut brace_depth = 0usize;
        while !self.at_end() {
            match self.current().kind {
                TokenKind::Comma if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => break,
                TokenKind::RBracket if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => break,
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
            self.advance();
        }
    }

    /// Parse `Callable[[param_types], return_type]` or `Callable[..., RetType]`.
    fn parse_callable_annot(&mut self, span: Span) -> TypeAnnot {
        self.advance(); // skip outer [

        let mut params = Vec::new();
        let syntax = if self.check(TokenKind::Ellipsis) {
            // Callable[..., RetType] — accept any params
            self.advance();
            params.push(TypeAnnot { kind: TypeAnnotKind::Ellipsis, span });
            CallableSyntax::Ellipsis
        } else if self.check(TokenKind::LBracket) {
            // Callable[[param_types], ret]
            self.advance(); // skip inner [
            while !self.check(TokenKind::RBracket) && !self.at_end() {
                params.push(self.parse_type_annot());
                if self.check(TokenKind::Comma) { self.advance(); }
            }
            self.expect(TokenKind::RBracket); // close inner ]
            CallableSyntax::ParamList
        } else {
            // Callable[P, R] or Callable[Concatenate[int, P], R] — ParamSpec form
            // Parse everything up to the last comma as params-spec, rest as return
            // Simple approach: consume all type annots separated by commas
            let first = self.parse_type_annot();
            params.push(first);
            CallableSyntax::ParamSpec
        };

        if self.check(TokenKind::Comma) { self.advance(); }

        let ret = if !self.check(TokenKind::RBracket) && !self.at_end() {
            self.parse_type_annot()
        } else {
            TypeAnnot { kind: TypeAnnotKind::Named("None".to_string()), span }
        };

        self.expect(TokenKind::RBracket); // close outer ]
        TypeAnnot { kind: TypeAnnotKind::Callable { params, ret: Box::new(ret), syntax }, span }
    }

    // ── Type parameters ──

    fn parse_type_param_annots(&mut self) -> Vec<TypeAnnot> {
        self.parse_type_statement_params()
    }

    fn parse_type_param_bound_annot(&mut self) -> TypeAnnot {
        let span = self.current().span;
        if self.check(TokenKind::LBracket) {
            self.advance();
            let mut items = Vec::new();
            while !self.check(TokenKind::RBracket) && !self.at_end() {
                items.push(self.parse_type_annot());
                if self.check(TokenKind::Comma) { self.advance(); }
            }
            if self.check(TokenKind::RBracket) { self.advance(); }
            return TypeAnnot {
                kind: TypeAnnotKind::Subscript {
                    name: "__TypeParamInvalidList".to_string(),
                    args: items,
                },
                span,
            };
        }
        if self.check(TokenKind::LParen) {
            self.advance();
            let mut items = Vec::new();
            let mut saw_comma = false;
            while !self.check(TokenKind::RParen) && !self.at_end() {
                items.push(self.parse_type_annot());
                if self.check(TokenKind::Comma) {
                    saw_comma = true;
                    self.advance();
                }
            }
            if self.check(TokenKind::RParen) { self.advance(); }
            if items.len() == 1 && !saw_comma {
                return items.into_iter().next().unwrap();
            }
            return TypeAnnot { kind: TypeAnnotKind::TypeList(items), span };
        }
        self.parse_type_annot()
    }

    fn parse_type_statement_params(&mut self) -> Vec<TypeAnnot> {
        if !self.check(TokenKind::LBracket) { return Vec::new(); }
        self.advance();
        let mut params = Vec::new();
        while !self.check(TokenKind::RBracket) && !self.at_end() {
            let prefix = if self.check(TokenKind::DoubleStar) {
                self.advance();
                "**"
            } else if self.check(TokenKind::Star) {
                self.advance();
                "*"
            } else {
                ""
            };
            let name = self.expect_ident().unwrap_or_default();
            let span = self.current().span;
            let raw_name = format!("{}{}", prefix, name);
            let annot = if self.check(TokenKind::Colon) {
                self.advance();
                let bound = self.parse_type_param_bound_annot();
                TypeAnnot {
                    kind: TypeAnnotKind::Subscript {
                        name: "__TypeParam".to_string(),
                        args: vec![
                            TypeAnnot {
                                kind: TypeAnnotKind::Named(raw_name),
                                span,
                            },
                            bound,
                        ],
                    },
                    span,
                }
            } else {
                TypeAnnot {
                    kind: TypeAnnotKind::Named(raw_name),
                    span,
                }
            };
            params.push(annot);
            if self.check(TokenKind::Comma) { self.advance(); }
        }
        self.expect(TokenKind::RBracket);
        params
    }

    fn parse_type_params(&mut self) -> Vec<String> {
        if !self.check(TokenKind::LBracket) { return Vec::new(); }
        self.advance();
        let mut params = Vec::new();
        while !self.check(TokenKind::RBracket) && !self.at_end() {
            // Preserve *Ts and **P prefixes for kind tracking
            let prefix = if self.check(TokenKind::DoubleStar) {
                self.advance();
                "**"
            } else if self.check(TokenKind::Star) {
                self.advance();
                "*"
            } else {
                ""
            };
            let name = self.expect_ident().unwrap_or_default();
            params.push(format!("{}{}", prefix, name));
            // Skip `: bound` (e.g. `T: str`)
            if self.check(TokenKind::Colon) {
                self.advance();
                // Consume the bound expression (single name or subscript like Sequence[int])
                let _ = self.parse_expr();
            }
            if self.check(TokenKind::Comma) { self.advance(); }
        }
        self.expect(TokenKind::RBracket);
        params
    }

    fn type_param_names_from_annots(annots: &[TypeAnnot]) -> Vec<String> {
        annots
            .iter()
            .filter_map(|annot| match &annot.kind {
                TypeAnnotKind::Named(name) => Some(name.clone()),
                TypeAnnotKind::Subscript { name, args } if name == "__TypeParam" && args.len() == 2 => {
                    match &args[0].kind {
                        TypeAnnotKind::Named(raw_name) => Some(raw_name.clone()),
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    /// Parse `Eq(a), Show(b)` after `where` keyword
    fn parse_constraints(&mut self) -> Vec<(String, String)> {
        let mut constraints = Vec::new();
        loop {
            let class_name = match self.expect_ident() {
                Some(n) => n,
                None => break,
            };
            if !self.check(TokenKind::LParen) { break; }
            self.advance();
            let param = self.expect_ident().unwrap_or_default();
            if self.check(TokenKind::RParen) { self.advance(); }
            constraints.push((class_name, param));
            if !self.check(TokenKind::Comma) { break; }
            self.advance();
        }
        constraints
    }

    // ── Parameters ──

    /// Parse lambda params — no type annotations (colon is body separator).
    fn parse_lambda_params(&mut self) -> Vec<Param> {
        let mut params = Vec::new();
        while !self.check(TokenKind::Colon) && !self.at_end() {
            let span = self.current().span;
            let kind = if self.check(TokenKind::DoubleStar) {
                self.advance();
                ParamKind::Kwargs
            } else if self.check(TokenKind::Star) {
                self.advance();
                ParamKind::Args
            } else {
                ParamKind::Positional
            };
            let name = self.expect_ident().unwrap_or_default();
            let default = if self.check(TokenKind::Assign) {
                self.advance();
                Some(self.parse_expr())
            } else {
                None
            };
            params.push(Param { name, kind, type_annot: None, default, span });
            if self.check(TokenKind::Comma) { self.advance(); }
        }
        params
    }

    fn parse_param_list(&mut self) -> (Vec<Param>, bool) {
        let mut params: Vec<Param> = Vec::new();
        let mut keyword_only = false;
        let mut uses_positional_only_syntax = false;
        while !self.check(TokenKind::RParen) && !self.check(TokenKind::Colon) && !self.at_end() {
            while self.check(TokenKind::Newline) {
                self.advance();
            }
            if self.check(TokenKind::RParen) || self.check(TokenKind::Colon) || self.at_end() {
                break;
            }
            // PEP 570: `/` marks end of positional-only parameters
            if self.check(TokenKind::Slash) {
                uses_positional_only_syntax = true;
                for param in &mut params {
                    if matches!(param.kind, ParamKind::Positional) {
                        param.kind = ParamKind::PositionalOnly;
                    }
                }
                self.advance();
                if self.check(TokenKind::Comma) { self.advance(); }
                continue;
            }
            let span = self.current().span;
            let kind = if self.check(TokenKind::DoubleStar) {
                self.advance();
                ParamKind::Kwargs
            } else if self.check(TokenKind::Star) {
                // Check for bare `*` (keyword-only separator) vs `*args`
                let is_bare = if self.pos + 1 < self.tokens.len() {
                    let next = self.tokens[self.pos + 1].kind;
                    next == TokenKind::Comma || next == TokenKind::RParen
                } else {
                    true
                };
                if is_bare {
                    self.advance(); // consume `*`
                    keyword_only = true;
                    if self.check(TokenKind::Comma) { self.advance(); }
                    continue;
                }
                self.advance();
                ParamKind::Args
            } else if keyword_only {
                ParamKind::KeywordOnly
            } else {
                ParamKind::Positional
            };
            let name = self.expect_ident().unwrap_or_default();
            let type_annot = if self.check(TokenKind::Colon) {
                self.advance();
                let annot = self.parse_type_annot();
                if !self.check(TokenKind::Assign)
                    && !self.check(TokenKind::Comma)
                    && !self.check(TokenKind::RParen)
                    && !self.at_end()
                {
                    self.skip_invalid_param_annotation_tail();
                    Some(TypeAnnot { kind: TypeAnnotKind::Unknown, span: annot.span })
                } else {
                    Some(annot)
                }
            } else {
                None
            };
            let default = if self.check(TokenKind::Assign) {
                self.advance();
                Some(self.parse_expr())
            } else {
                None
            };
            params.push(Param { name, kind, type_annot, default, span });
            if self.check(TokenKind::Comma) {
                self.advance();
            }
        }
        if !uses_positional_only_syntax {
            let mut saw_keyword_capable = false;
            for (idx, param) in params.iter_mut().enumerate() {
                if idx == 0 && matches!(param.name.as_str(), "self" | "cls") {
                    continue;
                }
                let historical = param.name.starts_with("__") && !param.name.ends_with("__");
                if historical && !saw_keyword_capable && matches!(param.kind, ParamKind::Positional) {
                    param.kind = ParamKind::PositionalOnly;
                    continue;
                }
                if matches!(param.kind, ParamKind::Positional | ParamKind::KeywordOnly) {
                    saw_keyword_capable = true;
                }
            }
        }
        (params, uses_positional_only_syntax)
    }

    fn skip_invalid_param_annotation_tail(&mut self) {
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut brace_depth = 0usize;
        while !self.at_end() {
            match self.current().kind {
                TokenKind::Comma | TokenKind::RParen
                    if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 =>
                {
                    break;
                }
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
            self.advance();
        }
    }

    // ── Patterns ──

    fn parse_pattern(&mut self) -> Pattern {
        let span = self.current().span;
        if self.check(TokenKind::LParen) {
            self.advance();
            let mut patterns = Vec::new();
            while !self.check(TokenKind::RParen) && !self.at_end() {
                patterns.push(self.parse_pattern());
                if self.check(TokenKind::Comma) { self.advance(); }
            }
            self.expect(TokenKind::RParen);
            if patterns.len() == 1 {
                patterns.pop().unwrap()
            } else {
                Pattern::Tuple(patterns, span)
            }
        } else {
            let first_name = self.expect_ident().unwrap_or_default();
            let first = if first_name == "_" {
                Pattern::Wildcard(span)
            } else {
                Pattern::Name(first_name, span)
            };
            if self.check(TokenKind::Comma) {
                let mut patterns = vec![first];
                while self.check(TokenKind::Comma) {
                    self.advance();
                    if self.at_end()
                        || matches!(
                            self.current().kind,
                            TokenKind::In | TokenKind::Colon | TokenKind::RParen | TokenKind::RBracket
                        )
                    {
                        break;
                    }
                    patterns.push(self.parse_pattern());
                }
                Pattern::Tuple(patterns, span)
            } else {
                first
            }
        }
    }

    // ── Blocks ──

    fn parse_block(&mut self) -> Vec<Stmt> {
        self.skip_newlines();
        if !self.check(TokenKind::Indent) {
            // Single-line block: `if True: pass`
            if self.check(TokenKind::Dedent) || self.check(TokenKind::Eof) {
                return Vec::new();
            }
            if let Some(stmt) = self.parse_stmt() {
                return vec![stmt];
            }
            return Vec::new();
        }
        self.advance(); // skip INDENT
        let mut stmts = Vec::new();
        self.skip_newlines();
        while !self.check(TokenKind::Dedent) && !self.at_end() {
            if let Some(stmt) = self.parse_stmt() {
                stmts.push(stmt);
            }
            self.skip_newlines();
        }
        if self.check(TokenKind::Dedent) { self.advance(); }
        stmts
    }

    // ── Helpers ──

    fn current(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> &Token {
        let tok = &self.tokens[self.pos.min(self.tokens.len() - 1)];
        if self.pos < self.tokens.len() - 1 { self.pos += 1; }
        tok
    }

    fn check(&self, kind: TokenKind) -> bool {
        self.current().kind == kind
    }

    fn at_end(&self) -> bool {
        self.current().kind == TokenKind::Eof
    }

    fn expect(&mut self, kind: TokenKind) -> Option<()> {
        if self.current().kind == kind {
            self.advance();
            Some(())
        } else {
            // Error recovery: skip
            Some(())  // TODO: proper error handling
        }
    }

    fn expect_ident(&mut self) -> Option<String> {
        if self.current().kind == TokenKind::Ident {
            let text = self.current().text.clone();
            self.advance();
            Some(text)
        } else {
            // Accept keywords as identifiers in some contexts (e.g., field names)
            let text = self.current().text.clone();
            self.advance();
            Some(text)
        }
    }

    /// Like `expect_ident` but returns `None` without consuming the token
    /// if the current token is not an identifier.
    fn expect_ident_strict(&mut self) -> Option<String> {
        if self.current().kind == TokenKind::Ident {
            let text = self.current().text.clone();
            self.advance();
            Some(text)
        } else {
            None
        }
    }

    fn skip_newlines(&mut self) {
        while self.check(TokenKind::Newline) || self.check(TokenKind::Comment) {
            self.advance();
        }
    }

    fn skip_expr_comments(&mut self) {
        while self.check(TokenKind::Comment) {
            self.advance();
        }
    }

    fn skip_module_trivia(&mut self) {
        loop {
            self.skip_newlines();
            if self.check(TokenKind::Indent) || self.check(TokenKind::Dedent) {
                self.advance();
                continue;
            }
            break;
        }
    }

    fn prev_span(&self) -> Span {
        if self.pos > 0 {
            self.tokens[self.pos - 1].span
        } else {
            Span::dummy()
        }
    }

    fn peek_is(&self, kind: TokenKind) -> bool {
        if self.pos + 1 < self.tokens.len() {
            self.tokens[self.pos + 1].kind == kind
        } else {
            false
        }
    }
}

// ── Utility functions ──

fn parse_int(text: &str) -> i64 {
    let clean = text.replace('_', "");
    if clean.starts_with("0x") || clean.starts_with("0X") {
        i64::from_str_radix(&clean[2..], 16).unwrap_or(0)
    } else if clean.starts_with("0o") || clean.starts_with("0O") {
        i64::from_str_radix(&clean[2..], 8).unwrap_or(0)
    } else if clean.starts_with("0b") || clean.starts_with("0B") {
        i64::from_str_radix(&clean[2..], 2).unwrap_or(0)
    } else {
        clean.parse().unwrap_or(0)
    }
}

fn parse_string_literal(text: &str) -> String {
    // Remove quotes
    let s = if text.starts_with("\"\"\"") || text.starts_with("'''") {
        &text[3..text.len()-3]
    } else {
        &text[1..text.len()-1]
    };
    // Basic escape handling
    s.replace("\\n", "\n")
     .replace("\\t", "\t")
     .replace("\\r", "\r")
     .replace("\\\\", "\\")
     .replace("\\\"", "\"")
     .replace("\\'", "'")
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    fn parse(src: &str) -> Module {
        let tokens = Lexer::new(src, 0).tokenize();
        Parser::new(tokens).parse_module()
    }

    #[test]
    fn test_assignment() {
        let module = parse("x = 42");
        assert_eq!(module.stmts.len(), 1);
        assert!(matches!(module.stmts[0].kind, StmtKind::Assign { .. }));
    }

    #[test]
    fn test_chained_assignment_is_lowered_right_to_left() {
        let module = parse("node = result = f()");
        assert_eq!(module.stmts.len(), 2, "stmts: {:?}", module.stmts);

        let StmtKind::Assign {
            target: Pattern::Name(name, _),
            value,
            ..
        } = &module.stmts[0].kind else {
            panic!("expected first stmt to assign result");
        };
        assert_eq!(name, "result");
        assert!(matches!(value.kind, ExprKind::Call { .. }));

        let StmtKind::Assign {
            target: Pattern::Name(name, _),
            value,
            ..
        } = &module.stmts[1].kind else {
            panic!("expected second stmt to assign node");
        };
        assert_eq!(name, "node");
        assert!(matches!(&value.kind, ExprKind::Ident(n) if n == "result"));
    }

    #[test]
    fn test_chained_assignment_preserves_non_name_target() {
        let module = parse("self.import_aliases[imp] = alias = h()");
        assert_eq!(module.stmts.len(), 2, "stmts: {:?}", module.stmts);

        let StmtKind::Assign {
            target: Pattern::Name(name, _),
            value,
            ..
        } = &module.stmts[0].kind else {
            panic!("expected first stmt to assign alias");
        };
        assert_eq!(name, "alias");
        assert!(matches!(value.kind, ExprKind::Call { .. }));

        let StmtKind::Reassign { target, value } = &module.stmts[1].kind else {
            panic!("expected second stmt to reassign indexed target");
        };
        assert!(matches!(target.kind, ExprKind::Index { .. }));
        assert!(matches!(&value.kind, ExprKind::Ident(n) if n == "alias"));
    }

    #[test]
    fn test_annotated_assignment() {
        let module = parse("x: int = 42");
        assert_eq!(module.stmts.len(), 1);
        if let StmtKind::Assign { type_annot, .. } = &module.stmts[0].kind {
            assert!(type_annot.is_some());
        } else {
            panic!("Expected Assign");
        }
    }

    #[test]
    fn test_bytes_literal_expr() {
        let module = parse("x = b\"test\"");
        let StmtKind::Assign { value, .. } = &module.stmts[0].kind else {
            panic!("Expected Assign");
        };
        assert!(matches!(&value.kind, ExprKind::Bytes(bytes) if bytes == b"test"));
    }

    #[test]
    fn test_adjacent_string_literals_are_concatenated() {
        let module = parse("x = \"ab\" \"cd\"");
        let StmtKind::Assign { value, .. } = &module.stmts[0].kind else {
            panic!("Expected Assign");
        };
        assert!(matches!(&value.kind, ExprKind::Str(s) if s == "abcd"));
    }

    #[test]
    fn test_adjacent_bytes_literals_are_concatenated() {
        let module = parse("x = b\"ab\" b\"cd\"");
        let StmtKind::Assign { value, .. } = &module.stmts[0].kind else {
            panic!("Expected Assign");
        };
        assert!(matches!(&value.kind, ExprKind::Bytes(bytes) if bytes == b"abcd"));
    }

    #[test]
    fn test_function_def() {
        let module = parse("def f(x: int, y: float) -> bool:\n    return x > y");
        assert_eq!(module.stmts.len(), 1);
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.name, "f");
            assert_eq!(fun.params.len(), 2);
            assert!(fun.return_type.is_some());
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_class_def() {
        let module = parse("class Point:\n    pass");
        if let StmtKind::ClassDef(cls) = &module.stmts[0].kind {
            assert_eq!(cls.name, "Point");
        } else {
            panic!("Expected ClassDef");
        }
    }

    #[test]
    fn test_tensor_annotation() {
        let module = parse("x: Tensor[128, 784] = zeros(128, 784)");
        if let StmtKind::Assign { type_annot: Some(ta), .. } = &module.stmts[0].kind {
            if let TypeAnnotKind::Subscript { name, args } = &ta.kind {
                assert_eq!(name, "Tensor");
                assert_eq!(args.len(), 2);
            } else {
                panic!("Expected Subscript");
            }
        } else {
            panic!("Expected annotated Assign");
        }
    }

    #[test]
    fn test_type_statement_preserves_type_params() {
        let module = parse("type Alias[T: str, *Ts, **P] = tuple[T, *Ts]");
        let StmtKind::Assign { type_annot: Some(ta), .. } = &module.stmts[0].kind else {
            panic!("Expected type statement to parse as annotated assign");
        };
        match &ta.kind {
            TypeAnnotKind::Subscript { name, args } => {
                assert_eq!(name, "__TypeStatement");
                match &args[0].kind {
                    TypeAnnotKind::Subscript { name, args } => {
                        assert_eq!(name, "__TypeParam");
                        assert!(matches!(&args[0].kind, TypeAnnotKind::Named(n) if n == "T"));
                        assert!(matches!(&args[1].kind, TypeAnnotKind::Named(n) if n == "str"));
                    }
                    other => panic!("expected bounded type param marker, got {other:?}"),
                }
                let names: Vec<&str> = args[1..]
                    .iter()
                    .map(|arg| match &arg.kind {
                        TypeAnnotKind::Named(name) => name.as_str(),
                        _ => panic!("expected synthetic type-param marker"),
                    })
                    .collect();
                assert_eq!(names, vec!["*Ts", "**P"]);
            }
            other => panic!("expected synthetic __TypeStatement subscript, got {other:?}"),
        }
    }

    #[test]
    fn test_perform() {
        let module = parse("result = perform IO.read(path)");
        // perform parsed as Perform expression
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            assert!(matches!(value.kind, ExprKind::Perform(_)));
        } else {
            panic!("Expected Assign with Perform");
        }
    }

    #[test]
    fn test_matmul() {
        let module = parse("y = w @ x");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::BinOp { op, .. } = &value.kind {
                assert_eq!(*op, BinOp::MatMul);
            } else {
                panic!("Expected BinOp");
            }
        } else {
            panic!("Expected Assign");
        }
    }

    #[test]
    fn test_derivative() {
        let module = parse("grads = d loss(w, x, y) / d w");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            assert!(matches!(value.kind, ExprKind::Derivative { .. }));
        } else {
            panic!("Expected Assign with Derivative");
        }
    }

    #[test]
    fn test_import() {
        let module = parse("from dx import Tensor, grad");
        if let StmtKind::Import(imp) = &module.stmts[0].kind {
            if let ImportKind::From { path, names } = &imp.kind {
                assert_eq!(path, &["dx"]);
                assert_eq!(names.len(), 2);
            } else {
                panic!("Expected From import");
            }
        } else {
            panic!("Expected Import");
        }
    }

    #[test]
    fn test_relative_from_import() {
        let module = parse("from ._urls import URL");
        if let StmtKind::Import(imp) = &module.stmts[0].kind {
            if let ImportKind::From { path, names } = &imp.kind {
                assert_eq!(path, &["_urls"]);
                assert_eq!(names, &vec![("URL".to_string(), None)]);
            } else {
                panic!("Expected From import");
            }
        } else {
            panic!("Expected Import");
        }
        assert_eq!(module.stmts.len(), 1);
    }

    #[test]
    fn test_with_handler() {
        let module = parse("with FileIO():\n    result = load_config()");
        assert!(matches!(module.stmts[0].kind, StmtKind::With { .. }));
    }

    #[test]
    fn test_for_else_parses_as_loop_else_body() {
        let module = parse("for x in xs:\n    pass\nelse:\n    y = 1\n");
        let StmtKind::For { else_body, .. } = &module.stmts[0].kind else {
            panic!("Expected For");
        };
        assert!(else_body.is_some(), "missing for-else body");
    }

    #[test]
    fn test_while_else_parses_as_loop_else_body() {
        let module = parse("while cond:\n    pass\nelse:\n    y = 1\n");
        let StmtKind::While { else_body, .. } = &module.stmts[0].kind else {
            panic!("Expected While");
        };
        assert!(else_body.is_some(), "missing while-else body");
    }

    #[test]
    fn test_async_def() {
        let module = parse("async def fetch(url):\n    return await get(url)");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert!(fun.is_async);
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_list_comprehension() {
        let module = parse("result = [x * 2 for x in range(10) if x > 3]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            assert!(matches!(value.kind, ExprKind::ListComp { .. }));
        } else {
            panic!("Expected ListComp");
        }
    }

    #[test]
    fn test_parenthesized_generator_expression() {
        let module = parse("result = next(x for x in xs)");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            let ExprKind::Call { args, .. } = &value.kind else {
                panic!("Expected Call");
            };
            assert_eq!(args.len(), 1);
            assert!(matches!(args[0].kind, ExprKind::ListComp { .. }));
        } else {
            panic!("Expected Assign");
        }
    }

    #[test]
    fn test_dict_comprehension() {
        let module = parse("result = {k: v for k, v in items}");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            assert!(matches!(value.kind, ExprKind::DictComp { .. }));
        } else {
            panic!("Expected DictComp");
        }
    }

    #[test]
    fn test_lambda() {
        let module = parse("f = lambda x: x + 1");
        assert_eq!(module.stmts.len(), 1, "expected 1 stmt, got: {:?}", module.stmts.iter().map(|s| format!("{:?}", s.kind)).collect::<Vec<_>>());
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            assert!(matches!(value.kind, ExprKind::Lambda { .. }));
        } else {
            panic!("Expected Assign with Lambda");
        }
    }

    #[test]
    fn test_type_params() {
        let module = parse("def linear[inp, out](x: Tensor[inp]) -> Tensor[out]:\n    pass");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.type_params, vec!["inp", "out"]);
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_slice_basic() {
        let module = parse("a = xs[1:3]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::Index { index, .. } = &value.kind {
                assert!(matches!(index.kind, ExprKind::Slice { .. }));
                if let ExprKind::Slice { start, stop, step } = &index.kind {
                    assert!(start.is_some());
                    assert!(stop.is_some());
                    assert!(step.is_none());
                }
            } else {
                panic!("Expected Index");
            }
        } else {
            panic!("Expected Assign");
        }
    }

    #[test]
    fn test_slice_open_end() {
        let module = parse("a = xs[2:]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::Index { index, .. } = &value.kind {
                if let ExprKind::Slice { start, stop, step } = &index.kind {
                    assert!(start.is_some());
                    assert!(stop.is_none());
                    assert!(step.is_none());
                } else {
                    panic!("Expected Slice");
                }
            } else {
                panic!("Expected Index");
            }
        }
    }

    #[test]
    fn test_slice_open_start() {
        let module = parse("a = xs[:5]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::Index { index, .. } = &value.kind {
                if let ExprKind::Slice { start, stop, step } = &index.kind {
                    assert!(start.is_none());
                    assert!(stop.is_some());
                    assert!(step.is_none());
                } else {
                    panic!("Expected Slice");
                }
            } else {
                panic!("Expected Index");
            }
        }
    }

    #[test]
    fn test_slice_with_step() {
        let module = parse("a = xs[::2]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::Index { index, .. } = &value.kind {
                if let ExprKind::Slice { start, stop, step } = &index.kind {
                    assert!(start.is_none());
                    assert!(stop.is_none());
                    assert!(step.is_some());
                } else {
                    panic!("Expected Slice");
                }
            } else {
                panic!("Expected Index");
            }
        }
    }

    #[test]
    fn test_slice_full() {
        let module = parse("a = xs[1:5:2]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::Index { index, .. } = &value.kind {
                if let ExprKind::Slice { start, stop, step } = &index.kind {
                    assert!(start.is_some());
                    assert!(stop.is_some());
                    assert!(step.is_some());
                } else {
                    panic!("Expected Slice");
                }
            } else {
                panic!("Expected Index");
            }
        }
    }

    #[test]
    fn test_slice_multidim() {
        let module = parse("a = m[:, 0]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::Index { index, .. } = &value.kind {
                // Multi-dim: should be a Tuple of [Slice(:), Int(0)]
                if let ExprKind::Tuple(items) = &index.kind {
                    assert_eq!(items.len(), 2);
                    assert!(matches!(items[0].kind, ExprKind::Slice { .. }));
                    assert!(matches!(items[1].kind, ExprKind::Int(0)));
                } else {
                    panic!("Expected Tuple for multidim, got: {:?}", index.kind);
                }
            } else {
                panic!("Expected Index");
            }
        }
    }

    #[test]
    fn test_slice_copy() {
        let module = parse("a = xs[:]");
        if let StmtKind::Assign { value, .. } = &module.stmts[0].kind {
            if let ExprKind::Index { index, .. } = &value.kind {
                if let ExprKind::Slice { start, stop, step } = &index.kind {
                    assert!(start.is_none());
                    assert!(stop.is_none());
                    assert!(step.is_none());
                } else {
                    panic!("Expected Slice");
                }
            } else {
                panic!("Expected Index");
            }
        }
    }

    #[test]
    fn test_try_except_basic() {
        let module = parse("try:\n    x = 1\nexcept ValueError:\n    x = 0");
        if let StmtKind::Try { try_body, except_handlers, else_body, finally_body } = &module.stmts[0].kind {
            assert_eq!(try_body.len(), 1);
            assert_eq!(except_handlers.len(), 1);
            assert!(except_handlers[0].exception_type.is_some());
            assert!(except_handlers[0].name.is_none());
            assert!(else_body.is_none());
            assert!(finally_body.is_none());
        } else {
            panic!("Expected Try, got: {:?}", module.stmts[0].kind);
        }
    }

    #[test]
    fn test_try_except_as() {
        let module = parse("try:\n    x = 1\nexcept ValueError as e:\n    print(e)");
        if let StmtKind::Try { except_handlers, .. } = &module.stmts[0].kind {
            assert_eq!(except_handlers[0].name.as_deref(), Some("e"));
        } else {
            panic!("Expected Try");
        }
    }

    #[test]
    fn test_try_except_tuple_type_as_name() {
        let module = parse(
            "try:\n    x = 1\nexcept (ValueError, AttributeError) as e:\n    print(e)\n",
        );
        if let StmtKind::Try { except_handlers, .. } = &module.stmts[0].kind {
            assert_eq!(except_handlers.len(), 1);
            assert_eq!(except_handlers[0].name.as_deref(), Some("e"));
            assert!(matches!(
                except_handlers[0].exception_type.as_ref().map(|expr| &expr.kind),
                Some(ExprKind::Tuple(items)) if items.len() == 2
            ));
        } else {
            panic!("Expected Try");
        }
    }

    #[test]
    fn test_try_except_multiple() {
        let module = parse("try:\n    x = 1\nexcept ValueError:\n    pass\nexcept TypeError:\n    pass");
        if let StmtKind::Try { except_handlers, .. } = &module.stmts[0].kind {
            assert_eq!(except_handlers.len(), 2);
        } else {
            panic!("Expected Try");
        }
    }

    #[test]
    fn test_try_except_else_finally() {
        let module = parse("try:\n    x = 1\nexcept:\n    pass\nelse:\n    y = 2\nfinally:\n    z = 3");
        if let StmtKind::Try { except_handlers, else_body, finally_body, .. } = &module.stmts[0].kind {
            assert_eq!(except_handlers.len(), 1);
            assert!(except_handlers[0].exception_type.is_none()); // bare except
            assert!(else_body.is_some());
            assert!(finally_body.is_some());
        } else {
            panic!("Expected Try");
        }
    }

    #[test]
    fn test_try_finally_only() {
        let module = parse("try:\n    x = 1\nfinally:\n    cleanup()");
        if let StmtKind::Try { except_handlers, finally_body, .. } = &module.stmts[0].kind {
            assert!(except_handlers.is_empty());
            assert!(finally_body.is_some());
        } else {
            panic!("Expected Try");
        }
    }

    #[test]
    fn test_raise_basic() {
        let module = parse("raise ValueError('error')");
        if let StmtKind::Raise { exception, cause } = &module.stmts[0].kind {
            assert!(exception.is_some());
            assert!(cause.is_none());
        } else {
            panic!("Expected Raise");
        }
    }

    #[test]
    fn test_raise_from() {
        let module = parse("raise RuntimeError('wrap') from orig");
        if let StmtKind::Raise { exception, cause } = &module.stmts[0].kind {
            assert!(exception.is_some());
            assert!(cause.is_some());
        } else {
            panic!("Expected Raise");
        }
    }

    #[test]
    fn test_raise_bare() {
        let module = parse("raise");
        if let StmtKind::Raise { exception, cause } = &module.stmts[0].kind {
            assert!(exception.is_none());
            assert!(cause.is_none());
        } else {
            panic!("Expected Raise");
        }
    }

    #[test]
    fn test_args_param() {
        let module = parse("def f(*args): pass");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.params.len(), 1);
            assert_eq!(fun.params[0].name, "args");
            assert_eq!(fun.params[0].kind, ParamKind::Args);
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_kwargs_param() {
        let module = parse("def f(**kwargs): pass");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.params.len(), 1);
            assert_eq!(fun.params[0].name, "kwargs");
            assert_eq!(fun.params[0].kind, ParamKind::Kwargs);
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_mixed_params() {
        let module = parse("def f(a, *args, **kwargs): pass");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.params.len(), 3);
            assert_eq!(fun.params[0].kind, ParamKind::Positional);
            assert_eq!(fun.params[1].kind, ParamKind::Args);
            assert_eq!(fun.params[2].kind, ParamKind::Kwargs);
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_resume() {
        let module = parse("resume(42)");
        if let StmtKind::Expr(expr) = &module.stmts[0].kind {
            if let ExprKind::Resume(inner) = &expr.kind {
                assert!(matches!(&inner.kind, ExprKind::Int(42)));
            } else {
                panic!("Expected Resume, got: {:?}", expr.kind);
            }
        } else {
            panic!("Expected Expr");
        }
    }

    #[test]
    fn test_double_star_unpack_call() {
        let module = parse("f(**d)");
        if let StmtKind::Expr(expr) = &module.stmts[0].kind {
            if let ExprKind::Call { kwargs, .. } = &expr.kind {
                assert_eq!(kwargs.len(), 1);
                assert_eq!(kwargs[0].0, "**");
                assert!(matches!(&kwargs[0].1.kind, ExprKind::Ident(n) if n == "d"));
            } else {
                panic!("Expected Call");
            }
        } else {
            panic!("Expected Expr");
        }
    }

    #[test]
    fn test_star_unpack_call() {
        let module = parse("f(*xs)");
        if let StmtKind::Expr(expr) = &module.stmts[0].kind {
            if let ExprKind::Call { args, .. } = &expr.kind {
                assert_eq!(args.len(), 1);
                assert!(matches!(&args[0].kind, ExprKind::Starred(inner)
                    if matches!(&inner.kind, ExprKind::Ident(n) if n == "xs")));
            } else {
                panic!("Expected Call");
            }
        } else {
            panic!("Expected Expr");
        }
    }

    #[test]
    fn test_where_single_constraint() {
        let module = parse("def f(x) where Show(a):\n    return x\n");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.constraints.len(), 1);
            assert_eq!(fun.constraints[0], ("Show".to_string(), "a".to_string()));
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_where_multiple_constraints() {
        let module = parse("def f(x) where Eq(a), Show(a):\n    return x\n");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.constraints.len(), 2);
            assert_eq!(fun.constraints[0], ("Eq".to_string(), "a".to_string()));
            assert_eq!(fun.constraints[1], ("Show".to_string(), "a".to_string()));
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_where_with_return_type() {
        let module = parse("def f(x) -> str where Show(a):\n    return x\n");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert!(fun.return_type.is_some());
            assert_eq!(fun.constraints.len(), 1);
            assert_eq!(fun.constraints[0], ("Show".to_string(), "a".to_string()));
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_no_where_no_constraints() {
        let module = parse("def f(x):\n    return x\n");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert!(fun.constraints.is_empty());
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_global() {
        let module = parse("global x, y");
        assert!(matches!(&module.stmts[0].kind, StmtKind::Global(names) if names == &["x", "y"]));
    }

    #[test]
    fn test_nonlocal() {
        let module = parse("nonlocal x");
        assert!(matches!(&module.stmts[0].kind, StmtKind::Nonlocal(names) if names == &["x"]));
    }

    #[test]
    fn test_del() {
        let module = parse("del x");
        if let StmtKind::Delete(targets) = &module.stmts[0].kind {
            assert_eq!(targets.len(), 1);
            assert!(matches!(&targets[0].kind, ExprKind::Ident(n) if n == "x"));
        } else {
            panic!("Expected Delete");
        }
    }

    #[test]
    fn test_assert() {
        let module = parse("assert x > 0, \"must be positive\"");
        if let StmtKind::Assert { test, msg } = &module.stmts[0].kind {
            assert!(matches!(&test.kind, ExprKind::BinOp { op: BinOp::Gt, .. }));
            assert!(msg.is_some());
        } else {
            panic!("Expected Assert");
        }
    }

    #[test]
    fn test_walrus() {
        let module = parse("(x := 42)");
        if let StmtKind::Expr(expr) = &module.stmts[0].kind {
            if let ExprKind::Walrus { target, value } = &expr.kind {
                assert_eq!(target, "x");
                assert!(matches!(&value.kind, ExprKind::Int(42)));
            } else {
                panic!("Expected Walrus, got: {:?}", expr.kind);
            }
        } else {
            panic!("Expected Expr");
        }
    }

    #[test]
    fn test_keyword_only_params() {
        let module = parse("def f(a, *, b, c=1):\n    pass\n");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.params.len(), 3);
            assert_eq!(fun.params[0].kind, ParamKind::Positional);
            assert_eq!(fun.params[0].name, "a");
            assert_eq!(fun.params[1].kind, ParamKind::KeywordOnly);
            assert_eq!(fun.params[1].name, "b");
            assert_eq!(fun.params[2].kind, ParamKind::KeywordOnly);
            assert_eq!(fun.params[2].name, "c");
            assert!(fun.params[2].default.is_some());
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_positional_only_params() {
        let module = parse("def f(a, b=0, /, c=1):\n    pass\n");
        if let StmtKind::FunDef(fun) = &module.stmts[0].kind {
            assert_eq!(fun.params.len(), 3);
            assert_eq!(fun.params[0].kind, ParamKind::PositionalOnly);
            assert_eq!(fun.params[1].kind, ParamKind::PositionalOnly);
            assert_eq!(fun.params[2].kind, ParamKind::Positional);
        } else {
            panic!("Expected FunDef");
        }
    }

    #[test]
    fn test_async_for() {
        let module = parse("async for x in gen():\n    pass\n");
        assert!(matches!(&module.stmts[0].kind, StmtKind::For { .. }));
    }

    #[test]
    fn test_async_with() {
        let module = parse("async with ctx() as c:\n    pass\n");
        if let StmtKind::With { name, .. } = &module.stmts[0].kind {
            assert!(matches!(name, Some(Pattern::Name(name, _)) if name == "c"));
        } else {
            panic!("Expected With");
        }
    }

    #[test]
    fn test_with_tuple_pattern() {
        let module = parse("with ctx() as (ref, maybe_schema):\n    pass\n");
        if let StmtKind::With { name, .. } = &module.stmts[0].kind {
            assert!(matches!(
                name,
                Some(Pattern::Tuple(items, _))
                    if items.len() == 2
                        && matches!(&items[0], Pattern::Name(name, _) if name == "ref")
                        && matches!(&items[1], Pattern::Name(name, _) if name == "maybe_schema")
            ));
        } else {
            panic!("Expected With");
        }
    }

    #[test]
    fn test_with_multiple_items_lowers_to_nested_withs() {
        let module = parse("with a(), b() as c:\n    pass\n");
        let StmtKind::With { context: first_ctx, name: first_name, body, .. } = &module.stmts[0].kind else {
            panic!("Expected outer With");
        };
        assert!(matches!(first_ctx.kind, ExprKind::Call { .. }));
        assert!(first_name.is_none());
        let StmtKind::With { context: second_ctx, name: second_name, .. } = &body[0].kind else {
            panic!("Expected nested With");
        };
        assert!(matches!(second_ctx.kind, ExprKind::Call { .. }));
        assert!(matches!(second_name, Some(Pattern::Name(name, _)) if name == "c"));
    }

    #[test]
    fn test_with_parenthesized_multiple_items_lowers_to_nested_withs() {
        let module = parse(
            "with (\n\
             \x20\x20\x20\x20a(),\n\
             \x20\x20\x20\x20b() as (ref, maybe_schema),\n\
             ):\n\
             \x20\x20\x20\x20pass\n",
        );
        let StmtKind::With { body, .. } = &module.stmts[0].kind else {
            panic!("Expected outer With");
        };
        let StmtKind::With { name, .. } = &body[0].kind else {
            panic!("Expected nested With");
        };
        assert!(matches!(
            name,
            Some(Pattern::Tuple(items, _))
                if items.len() == 2
                    && matches!(&items[0], Pattern::Name(name, _) if name == "ref")
                    && matches!(&items[1], Pattern::Name(name, _) if name == "maybe_schema")
        ));
    }

    #[test]
    fn test_nested_elif_chain_parses_as_single_if_stmt() {
        let module = parse(
            "def iter_rich_args(rich_args):\n\
             \x20\x20\x20\x20for arg in rich_args:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20if _safe_isinstance(arg, tuple):\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20if len(arg) == 3:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield 3\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20elif len(arg) == 2:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield 2\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20elif len(arg) == 1:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield 1\n\
             \x20\x20\x20\x20\x20\x20\x20\x20else:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield 0\n",
        );
        let StmtKind::FunDef(fun) = &module.stmts[0].kind else {
            panic!("Expected FunDef");
        };
        let StmtKind::For { body, .. } = &fun.body[0].kind else {
            panic!("Expected For");
        };
        let StmtKind::If { branches, else_body } = &body[0].kind else {
            panic!("Expected outer If");
        };
        assert_eq!(branches.len(), 1);
        assert!(else_body.is_some());
        let StmtKind::If { branches, else_body } = &branches[0].1[0].kind else {
            panic!("Expected nested If");
        };
        assert_eq!(branches.len(), 3, "nested if lost elif branches: {branches:?}");
        assert!(else_body.is_none());
    }

    #[test]
    fn test_multiline_elif_condition_parses_as_if_branch() {
        let module = parse(
            "def render(obj, fake_attributes):\n\
             \x20\x20\x20\x20if cond:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20return 1\n\
             \x20\x20\x20\x20elif (\n\
             \x20\x20\x20\x20\x20\x20\x20\x20is_dataclass(obj)\n\
             \x20\x20\x20\x20\x20\x20\x20\x20and not fake_attributes\n\
             \x20\x20\x20\x20):\n\
             \x20\x20\x20\x20\x20\x20\x20\x20return 2\n",
        );
        let StmtKind::FunDef(fun) = &module.stmts[0].kind else {
            panic!("Expected FunDef");
        };
        let StmtKind::If { branches, else_body } = &fun.body[0].kind else {
            panic!("Expected If");
        };
        assert_eq!(branches.len(), 2, "missing elif branch: {branches:?}");
        assert!(else_body.is_none());
    }

    #[test]
    fn test_parenthesized_bool_expr_skips_comment_before_or() {
        let module = parse(
            "def f(keys_schema):\n\
             \x20\x20\x20\x20if (\n\
             \x20\x20\x20\x20\x20\x20\x20\x20(keys_schema.get('type') == 'string' and len(keys_schema) > 1)\n\
             \x20\x20\x20\x20\x20\x20\x20\x20# comment\n\
             \x20\x20\x20\x20\x20\x20\x20\x20or '$ref' in keys_schema\n\
             \x20\x20\x20\x20):\n\
             \x20\x20\x20\x20\x20\x20\x20\x20return 1\n",
        );
        let StmtKind::FunDef(fun) = &module.stmts[0].kind else {
            panic!("Expected FunDef");
        };
        let StmtKind::If { branches, .. } = &fun.body[0].kind else {
            panic!("Expected If");
        };
        assert_eq!(branches.len(), 1);
        assert!(matches!(branches[0].0.kind, ExprKind::BinOp { op: BinOp::Or, .. }));
    }

    #[test]
    fn test_rich_to_repr_snippet_keeps_except_handler() {
        let module = parse(
            "def to_repr(obj, max_string):\n\
             \x20\x20\x20\x20if (\n\
             \x20\x20\x20\x20\x20\x20\x20\x20max_string is not None\n\
             \x20\x20\x20\x20\x20\x20\x20\x20and len(obj) > max_string\n\
             \x20\x20\x20\x20):\n\
             \x20\x20\x20\x20\x20\x20\x20\x20truncated = len(obj) - max_string\n\
             \x20\x20\x20\x20\x20\x20\x20\x20obj_repr = f\"{obj[:max_string]!r}+{truncated}\"\n\
             \x20\x20\x20\x20else:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20try:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20obj_repr = repr(obj)\n\
             \x20\x20\x20\x20\x20\x20\x20\x20except Exception as error:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20obj_repr = f\"<repr-error {str(error)!r}>\"\n\
             \x20\x20\x20\x20return obj_repr\n",
        );
        let StmtKind::FunDef(fun) = &module.stmts[0].kind else {
            panic!("Expected FunDef");
        };
        let StmtKind::If { branches, else_body } = &fun.body[0].kind else {
            panic!("Expected If");
        };
        assert_eq!(branches.len(), 1);
        let else_body = else_body.as_ref().expect("missing else body");
        let StmtKind::Try { except_handlers, .. } = &else_body[0].kind else {
            panic!("Expected Try in else body");
        };
        assert_eq!(except_handlers[0].name.as_deref(), Some("error"));
    }

    #[test]
    fn test_rich_iter_rich_args_snippet_keeps_elif_chain() {
        let module = parse(
            "def iter_rich_args(rich_args):\n\
             \x20\x20\x20\x20for arg in rich_args:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20if _safe_isinstance(arg, tuple):\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20if len(arg) == 3:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20key, child, default = arg\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20if default == child:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20continue\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield key, child\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20elif len(arg) == 2:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20key, child = arg\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield key, child\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20elif len(arg) == 1:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield arg[0]\n\
             \x20\x20\x20\x20\x20\x20\x20\x20else:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20yield arg\n",
        );
        let StmtKind::FunDef(fun) = &module.stmts[0].kind else {
            panic!("Expected FunDef");
        };
        let StmtKind::For { body, .. } = &fun.body[0].kind else {
            panic!("Expected For");
        };
        let StmtKind::If { branches, else_body } = &body[0].kind else {
            panic!("Expected outer If");
        };
        assert_eq!(branches.len(), 1);
        assert!(else_body.is_some());
        let StmtKind::If { branches, else_body } = &branches[0].1[0].kind else {
            panic!("Expected nested If");
        };
        assert_eq!(branches.len(), 3, "nested if lost elif branches: {branches:?}");
        assert!(else_body.is_none());
    }

    #[test]
    fn test_multiline_protocol_call_does_not_consume_following_decorated_class() {
        let module = parse(
            "from dataclasses import dataclass\n\
             from typing import Protocol\n\
             class P(Protocol):\n\
                 def __call__(\n\
                     self, x: int = ...\n\
                 ) -> None: ...\n\
             @dataclass\n\
             class C:\n\
                 x: int\n"
        );
        assert!(module.stmts.iter().any(|stmt|
            matches!(&stmt.kind, StmtKind::ClassDef(class) if class.name == "P")
        ), "missing protocol class: {:?}", module.stmts);
        assert!(module.stmts.iter().any(|stmt|
            matches!(&stmt.kind,
                StmtKind::Decorated { inner, .. }
                    if matches!(&inner.kind, StmtKind::ClassDef(class) if class.name == "C")
            )
        ), "missing decorated class: {:?}", module.stmts);
    }
}
