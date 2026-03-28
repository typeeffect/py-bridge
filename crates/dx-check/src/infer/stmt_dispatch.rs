use super::*;

impl Checker {
    pub(super) fn check_stmt(&mut self, stmt: &Stmt) -> Result<(), TypeError> {
        match &stmt.kind {
            StmtKind::Assign {
                target,
                type_annot,
                value,
            } => self.check_assign(target, type_annot.as_ref(), value, stmt.span),
            StmtKind::Reassign { target, value } => self.check_reassign(target, value, stmt.span),
            StmtKind::AnnReassign {
                target,
                type_annot,
                value,
            } => self.check_annotated_reassign(target, type_annot, value, stmt.span),
            StmtKind::FunDef(fun) => self.check_fundef(fun),
            StmtKind::ClassDef(class) => self.check_classdef_with_dataclass_span(class, None),
            StmtKind::EffectDef(effect) => self.check_effectdef(effect),
            StmtKind::Return(expr) => self.check_return_stmt(expr, stmt.span),
            StmtKind::Expr(expr) => self.check_expr_stmt(expr),
            StmtKind::For {
                target, iter, body, else_body, ..
            } => self.check_for(target, iter, body, else_body.as_deref(), stmt.span),
            StmtKind::While { cond, body, else_body } => {
                self.check_while(cond, body, else_body.as_deref(), stmt.span)
            }
            StmtKind::If {
                branches,
                else_body,
            } => self.check_if(branches, else_body, stmt.span),
            StmtKind::With {
                context,
                name,
                body,
                ..
            } => self.check_with(context, name.as_ref(), body, stmt.span),
            StmtKind::Import(import) => self.check_import_stmt(import),
            StmtKind::Pass | StmtKind::Break | StmtKind::Continue => self.check_noop_stmt(),
            StmtKind::Decorated { decorators, inner } => {
                self.check_decorated_stmt(decorators, inner, stmt.span)
            }
            StmtKind::Rewrite(_) => self.check_noop_stmt(),
            StmtKind::ComptimeIf { .. } => self.check_noop_stmt(),
            StmtKind::Match { subject, arms } => self.check_match_stmt(subject, arms),
            StmtKind::TypeClassDef(_) | StmtKind::InstanceDef(_) => self.check_noop_stmt(),
            StmtKind::Try {
                try_body,
                except_handlers,
                else_body,
                finally_body,
            } => self.check_try_stmt(try_body, except_handlers, else_body, finally_body),
            StmtKind::Raise { exception, cause } => self.check_raise_stmt(exception, cause),
            StmtKind::Global(_) | StmtKind::Nonlocal(_) => self.check_noop_stmt(),
            StmtKind::Delete(targets) => self.check_delete_stmt(targets),
            StmtKind::Assert { test, msg } => self.check_assert_stmt(test, msg),
        }
    }
}
