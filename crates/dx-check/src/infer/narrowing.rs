use super::*;

impl Checker {
    // ── Type narrowing ──

    /// Remove `remove` from a union/optional type, returning the narrowed type.
    pub(super) fn narrow_remove(ty: &Type, remove: &Type) -> Type {
        match ty {
            Type::Union(members) => {
                let remaining: Vec<Type> = members
                    .iter()
                    .filter(|m| !Self::types_match(m, remove))
                    .cloned()
                    .collect();
                match remaining.len() {
                    0 => Type::Never,
                    1 => remaining.into_iter().next().unwrap(),
                    _ => Type::Union(remaining),
                }
            }
            Type::Optional(inner) => {
                if matches!(remove, Type::None) {
                    inner.as_ref().clone()
                } else if Self::types_match(inner, remove) {
                    Type::None
                } else {
                    ty.clone()
                }
            }
            _ => {
                if Self::types_match(ty, remove) {
                    Type::Never
                } else {
                    ty.clone()
                }
            }
        }
    }

    fn literal_string_type(values: &[String]) -> Type {
        match values.len() {
            0 => Type::Never,
            1 => Type::Literal(LiteralValue::Str(values[0].clone())),
            _ => Type::Union(
                values
                    .iter()
                    .map(|value| Type::Literal(LiteralValue::Str(value.clone())))
                    .collect(),
            ),
        }
    }

    fn extract_string_literal_values(expr: &Expr) -> Option<Vec<String>> {
        match &expr.kind {
            ExprKind::Str(value) => Some(vec![value.clone()]),
            ExprKind::Tuple(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let ExprKind::Str(value) = &item.kind else {
                        return None;
                    };
                    out.push(value.clone());
                }
                Some(out)
            }
            _ => None,
        }
    }

    fn narrow_to_string_literals(ty: &Type, values: &[String]) -> Option<Type> {
        match ty {
            Type::Literal(LiteralValue::Str(current)) => values
                .iter()
                .any(|value| value == current)
                .then(|| Type::Literal(LiteralValue::Str(current.clone()))),
            Type::Union(members) => {
                let mut narrowed = Vec::new();
                for member in members {
                    if let Some(narrowed_member) =
                        Self::narrow_to_string_literals(member, values)
                    {
                        narrowed.push(narrowed_member);
                    }
                }
                match narrowed.len() {
                    0 => None,
                    1 => narrowed.into_iter().next(),
                    _ => Some(Type::Union(narrowed)),
                }
            }
            _ => None,
        }
    }

    fn remove_string_literals(ty: &Type, values: &[String]) -> Type {
        match ty {
            Type::Union(members) => {
                let remaining: Vec<Type> = members
                    .iter()
                    .filter_map(|member| {
                        let narrowed = Self::remove_string_literals(member, values);
                        if matches!(narrowed, Type::Never) {
                            None
                        } else {
                            Some(narrowed)
                        }
                    })
                    .collect();
                match remaining.len() {
                    0 => Type::Never,
                    1 => remaining.into_iter().next().unwrap(),
                    _ => Type::Union(remaining),
                }
            }
            Type::Literal(LiteralValue::Str(current))
                if values.iter().any(|value| value == current) =>
            {
                Type::Never
            }
            other => other.clone(),
        }
    }

    fn tuple_fixed_candidates_by_length(ty: &Type, len: usize) -> Vec<Type> {
        match ty {
            Type::Tuple(items) if items.len() == len => vec![Type::Tuple(items.clone())],
            Type::TupleVar(inner) => {
                vec![Type::Tuple(
                    std::iter::repeat(inner.as_ref().clone()).take(len).collect(),
                )]
            }
            Type::TupleShape(shape) => {
                let min_len = shape.prefix.len() + shape.suffix.len();
                if len < min_len {
                    return Vec::new();
                }
                match &shape.middle {
                    None if len == min_len => {
                        let mut items = shape.prefix.clone();
                        items.extend(shape.suffix.clone());
                        vec![Type::Tuple(items)]
                    }
                    Some(TupleMiddle::Unbounded(inner)) => {
                        let middle_count = len - min_len;
                        let mut items = shape.prefix.clone();
                        items.extend(
                            std::iter::repeat(inner.as_ref().clone()).take(middle_count),
                        );
                        items.extend(shape.suffix.clone());
                        vec![Type::Tuple(items)]
                    }
                    _ => Vec::new(),
                }
            }
            Type::Union(members) => members
                .iter()
                .flat_map(|member| Self::tuple_fixed_candidates_by_length(member, len))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn narrow_tuple_type_by_length(ty: &Type, len: usize) -> Option<Type> {
        let candidates = Self::tuple_fixed_candidates_by_length(ty, len);
        match candidates.len() {
            0 => None,
            1 => candidates.into_iter().next(),
            _ => Some(Type::Union(candidates)),
        }
    }

    fn remove_tuple_length_members(ty: &Type, len: usize) -> Type {
        match ty {
            Type::Union(members) => {
                let remaining: Vec<Type> = members
                    .iter()
                    .filter(|member| Self::tuple_fixed_candidates_by_length(member, len).is_empty())
                    .cloned()
                    .collect();
                match remaining.len() {
                    0 => Type::Never,
                    1 => remaining.into_iter().next().unwrap(),
                    _ => Type::Union(remaining),
                }
            }
            other => other.clone(),
        }
    }

    fn tuple_pattern_type_name(pat: &Expr) -> Option<&str> {
        match &pat.kind {
            ExprKind::Call { func, args, kwargs } if args.is_empty() && kwargs.is_empty() => {
                match &func.kind {
                    ExprKind::Ident(name) => Some(name.as_str()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn refine_type_by_pattern_name(ty: &Type, pat_name: &str) -> Option<Type> {
        match ty {
            Type::Union(members) => {
                let refined: Vec<Type> = members
                    .iter()
                    .filter_map(|member| Self::refine_type_by_pattern_name(member, pat_name))
                    .collect();
                match refined.len() {
                    0 => None,
                    1 => refined.into_iter().next(),
                    _ => Some(Type::Union(refined)),
                }
            }
            _ => {
                let matches = match pat_name {
                    "str" => matches!(ty, Type::Str | Type::Literal(LiteralValue::Str(_))),
                    "int" => matches!(
                        ty,
                        Type::Int
                            | Type::Literal(LiteralValue::Int(_))
                            | Type::Bool
                            | Type::Literal(LiteralValue::Bool(_))
                    ),
                    "bool" => matches!(ty, Type::Bool | Type::Literal(LiteralValue::Bool(_))),
                    "float" => matches!(
                        ty,
                        Type::Float
                            | Type::Int
                            | Type::Literal(LiteralValue::Int(_))
                            | Type::Literal(LiteralValue::Bool(_))
                            | Type::Bool
                    ),
                    _ => true,
                };
                matches.then(|| ty.clone())
            }
        }
    }

    fn remove_type_by_pattern_name(ty: &Type, pat_name: &str) -> Option<Type> {
        match ty {
            Type::Union(members) => {
                let remaining: Vec<Type> = members
                    .iter()
                    .filter_map(|member| Self::remove_type_by_pattern_name(member, pat_name))
                    .collect();
                match remaining.len() {
                    0 => None,
                    1 => remaining.into_iter().next(),
                    _ => Some(Type::Union(remaining)),
                }
            }
            _ => {
                let matches = match pat_name {
                    "str" => matches!(ty, Type::Str | Type::Literal(LiteralValue::Str(_))),
                    "int" => matches!(
                        ty,
                        Type::Int
                            | Type::Literal(LiteralValue::Int(_))
                            | Type::Bool
                            | Type::Literal(LiteralValue::Bool(_))
                    ),
                    "bool" => matches!(ty, Type::Bool | Type::Literal(LiteralValue::Bool(_))),
                    "float" => matches!(
                        ty,
                        Type::Float
                            | Type::Int
                            | Type::Literal(LiteralValue::Int(_))
                            | Type::Literal(LiteralValue::Bool(_))
                            | Type::Bool
                    ),
                    _ => true,
                };
                if matches {
                    None
                } else {
                    Some(ty.clone())
                }
            }
        }
    }

    fn refine_tuple_items_by_pattern(items: &[Type], pattern: &[Expr]) -> Option<Type> {
        if items.len() != pattern.len() {
            return None;
        }
        let mut refined = Vec::with_capacity(items.len());
        for (pat, item_ty) in pattern.iter().zip(items.iter()) {
            if let Some(pat_name) = Self::tuple_pattern_type_name(pat) {
                refined.push(Self::refine_type_by_pattern_name(item_ty, pat_name)?);
            } else {
                refined.push(item_ty.clone());
            }
        }
        Some(Type::Tuple(refined))
    }

    fn tuple_pattern_fixed_candidates(ty: &Type, pattern: &[Expr]) -> Vec<Type> {
        match ty {
            Type::Tuple(items) => Self::refine_tuple_items_by_pattern(items, pattern)
                .into_iter()
                .collect(),
            Type::Union(members) => members
                .iter()
                .flat_map(|member| Self::tuple_pattern_fixed_candidates(member, pattern))
                .collect(),
            other => Self::tuple_fixed_candidates_by_length(other, pattern.len())
                .into_iter()
                .filter_map(|candidate| {
                    let Type::Tuple(items) = &candidate else {
                        return None;
                    };
                    Self::refine_tuple_items_by_pattern(items, pattern)
                })
                .collect(),
        }
    }

    fn tuple_pattern_remaining_member(ty: &Type, pattern: &[Expr]) -> Option<Type> {
        match ty {
            Type::Tuple(items) => {
                if items.len() != pattern.len() {
                    return Some(ty.clone());
                }
                let mut remaining = Vec::with_capacity(items.len());
                let mut changed = false;
                for (pat, item_ty) in pattern.iter().zip(items.iter()) {
                    if let Some(pat_name) = Self::tuple_pattern_type_name(pat) {
                        match Self::remove_type_by_pattern_name(item_ty, pat_name) {
                            Some(rest) => {
                                changed = true;
                                remaining.push(rest);
                            }
                            None => return None,
                        }
                    } else {
                        remaining.push(item_ty.clone());
                    }
                }
                if changed {
                    Some(Type::Tuple(remaining))
                } else {
                    None
                }
            }
            Type::Union(members) => {
                let remaining: Vec<Type> = members
                    .iter()
                    .filter_map(|member| Self::tuple_pattern_remaining_member(member, pattern))
                    .collect();
                match remaining.len() {
                    0 => None,
                    1 => remaining.into_iter().next(),
                    _ => Some(Type::Union(remaining)),
                }
            }
            other => {
                if Self::tuple_pattern_fixed_candidates(other, pattern).is_empty() {
                    Some(other.clone())
                } else {
                    None
                }
            }
        }
    }

    pub(super) fn narrow_tuple_type_by_pattern(ty: &Type, pattern: &[Expr]) -> Option<Type> {
        let candidates = Self::tuple_pattern_fixed_candidates(ty, pattern);
        match candidates.len() {
            0 => None,
            1 => candidates.into_iter().next(),
            _ => Some(Type::Union(candidates)),
        }
    }

    pub(super) fn remove_tuple_pattern_members(ty: &Type, pattern: &[Expr]) -> Type {
        match Self::tuple_pattern_remaining_member(ty, pattern) {
            Some(remaining) => remaining,
            None => Type::Never,
        }
    }

    pub(super) fn analyze_typeddict_key_presence(&self, cond: &Expr) -> Option<(String, String)> {
        match &cond.kind {
            ExprKind::BinOp { op: BinOp::In, left, right } => {
                let key_name = match &left.kind {
                    ExprKind::Str(key) => key.clone(),
                    _ => return None,
                };
                let binding_name = match &right.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => return None,
                };
                let binding = self.env.lookup(&binding_name)?;
                match self.subst.resolve_type(&binding.ty) {
                    Type::Record { name, .. }
                        if self.class_infos.get(&name).is_some_and(|info| info.is_typeddict) =>
                    {
                        Some((binding_name, key_name))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Analyze a condition expression for type narrowing patterns.
    /// Returns `Some((var_name, true_branch_type, else_branch_type))` if narrowing applies.
    pub(super) fn analyze_narrowing(&self, cond: &Expr) -> Option<(String, Type, Type)> {
        match &cond.kind {
            ExprKind::Call { func, args, .. } => {
                if let ExprKind::Ident(name) = &func.kind {
                    if name == "isinstance" && args.len() == 2 {
                        if let ExprKind::Ident(var_name) = &args[0].kind {
                            let var_ty = self.env.lookup(var_name)?.ty.clone();
                            let narrow_ty = self.expr_as_type(&args[1])?;
                            let else_ty = Self::narrow_remove(&var_ty, &narrow_ty);
                            return Some((var_name.clone(), narrow_ty, else_ty));
                        }
                    }
                }
                None
            }
            ExprKind::BinOp { op: BinOp::Eq, left, right } => {
                if let (ExprKind::Call { func, args, .. }, ExprKind::Int(n)) =
                    (&left.kind, &right.kind)
                {
                    if let ExprKind::Ident(name) = &func.kind {
                        if name == "len" && args.len() == 1 {
                            if let ExprKind::Ident(var_name) = &args[0].kind {
                                let var_ty = self.env.lookup(var_name)?.ty.clone();
                                let narrow_ty =
                                    Self::narrow_tuple_type_by_length(&var_ty, *n as usize)?;
                                let else_ty =
                                    Self::remove_tuple_length_members(&var_ty, *n as usize);
                                return Some((var_name.clone(), narrow_ty, else_ty));
                            }
                        }
                    }
                }
                if let (ExprKind::Int(n), ExprKind::Call { func, args, .. }) =
                    (&left.kind, &right.kind)
                {
                    if let ExprKind::Ident(name) = &func.kind {
                        if name == "len" && args.len() == 1 {
                            if let ExprKind::Ident(var_name) = &args[0].kind {
                                let var_ty = self.env.lookup(var_name)?.ty.clone();
                                let narrow_ty =
                                    Self::narrow_tuple_type_by_length(&var_ty, *n as usize)?;
                                let else_ty =
                                    Self::remove_tuple_length_members(&var_ty, *n as usize);
                                return Some((var_name.clone(), narrow_ty, else_ty));
                            }
                        }
                    }
                }
                if let (ExprKind::Ident(var_name), Some(values)) =
                    (&left.kind, Self::extract_string_literal_values(right))
                {
                    let var_ty = self.env.lookup(var_name)?.ty.clone();
                    let narrow_ty = Self::narrow_to_string_literals(&var_ty, &values)?;
                    let else_ty = Self::remove_string_literals(&var_ty, &values);
                    return Some((var_name.clone(), narrow_ty, else_ty));
                }
                if let (Some(values), ExprKind::Ident(var_name)) =
                    (Self::extract_string_literal_values(left), &right.kind)
                {
                    let var_ty = self.env.lookup(var_name)?.ty.clone();
                    let narrow_ty = Self::narrow_to_string_literals(&var_ty, &values)?;
                    let else_ty = Self::remove_string_literals(&var_ty, &values);
                    return Some((var_name.clone(), narrow_ty, else_ty));
                }
                None
            }
            ExprKind::BinOp { op: BinOp::In, left, right } => {
                if let (ExprKind::Ident(var_name), Some(values)) =
                    (&left.kind, Self::extract_string_literal_values(right))
                {
                    let var_ty = self.env.lookup(var_name)?.ty.clone();
                    let narrow_ty = Self::narrow_to_string_literals(&var_ty, &values)?;
                    let else_ty = Self::remove_string_literals(&var_ty, &values);
                    return Some((var_name.clone(), narrow_ty, else_ty));
                }
                None
            }
            ExprKind::BinOp { op: BinOp::Is, left, right } => {
                if let (ExprKind::Ident(var_name), ExprKind::None) = (&left.kind, &right.kind) {
                    let var_ty = self.env.lookup(var_name)?.ty.clone();
                    let else_ty = Self::narrow_remove(&var_ty, &Type::None);
                    return Some((var_name.clone(), Type::None, else_ty));
                }
                None
            }
            ExprKind::BinOp { op: BinOp::IsNot, left, right } => {
                if let (ExprKind::Ident(var_name), ExprKind::None) = (&left.kind, &right.kind) {
                    let var_ty = self.env.lookup(var_name)?.ty.clone();
                    let narrow_ty = Self::narrow_remove(&var_ty, &Type::None);
                    return Some((var_name.clone(), narrow_ty, Type::None));
                }
                None
            }
            ExprKind::UnaryOp { op: UnaryOp::Not, operand } => {
                if let Some((name, narrow_ty, else_ty)) = self.analyze_narrowing(operand) {
                    return Some((name, else_ty, narrow_ty));
                }
                None
            }
            _ => None,
        }
    }
}
