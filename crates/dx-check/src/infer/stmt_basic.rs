use super::*;

impl Checker {
    pub(super) fn check_return_stmt(&mut self, expr: &Option<Expr>, span: Span) -> Result<(), TypeError> {
        match expr {
            Some(e) => match self.infer_expr(e) {
                Ok(ty) => {
                    if let Some(current_returns) = self.function_return_value_types.last_mut() {
                        current_returns.push((ty, e.span));
                    }
                }
                Err(err) => {
                    if matches!(err.kind, TypeErrorKind::UndefinedVariable(_))
                        || Self::should_report_expr_error(&err)
                    {
                        self.errors.push(err);
                    }
                    if let Some(current_returns) = self.function_return_value_types.last_mut() {
                        current_returns.push((Type::Unknown, e.span));
                    }
                }
            },
            None => {
                if let Some(current_returns) = self.function_return_value_types.last_mut() {
                    current_returns.push((Type::None, span));
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_expr_stmt(&mut self, expr: &Expr) -> Result<(), TypeError> {
        if let Err(e) = self.infer_expr(expr)
            && (matches!(e.kind, TypeErrorKind::UndefinedVariable(_))
                || Self::should_report_expr_error(&e))
        {
            self.errors.push(e);
        }
        Ok(())
    }

    pub(super) fn check_import_stmt(&mut self, import: &uir::Import) -> Result<(), TypeError> {
        self.resolve_import(import);
        Ok(())
    }

    pub(super) fn check_noop_stmt(&mut self) -> Result<(), TypeError> {
        Ok(())
    }
}
