# Gap 01: tuples_type_compat.py — 13 missing

## Missing Lines
75, 76, 80, 81, 85, 86, 101, 102, 107, 111, 112, 126, 129

All are `assert_type(val, ...)` where `val` has a union type from a TypeAlias.

## Root Cause

`expr_support.rs:360-369`, function `assert_type_supported`:

```rust
pub(super) fn assert_type_supported(ty: &Type) -> bool {
    match ty {
        Type::Union(items) => {
            !items.is_empty()
                && items.iter().all(Self::assert_type_nested_supported)
                && items.iter().any(|item| matches!(item, Type::Tuple(_) | Type::TupleShape(_)))
                //  ^^^ THIS LINE: requires at least one Tuple in union
        }
        other => Self::assert_type_nested_supported(other),
    }
}
```

Line 365 requires at least one union member is `Tuple`/`TupleShape`. For generic union types like `int | str`, returns `false` → `assert_type` check silently skipped.

## Fix

Remove the tuple requirement:

```rust
Type::Union(items) => {
    !items.is_empty() && items.iter().all(Self::assert_type_nested_supported)
}
```

This matches `assert_type_expected_supported` (line 371-375) which already uses this simpler check.

## Risk

Medium — removing the filter may expose more assert_type checks that produce FP. Test carefully with full conformance.

## Canary

```bash
python3 scripts/canary.py tuples_type_compat
# Expected: TP goes from 19 to 32
```

## Note esperto
- La diagnosi tecnica e plausibile, ma la broad patch globale e gia stata provata su `assert_type`.
- Esito del tentativo globale:
  - TP guadagnati in canary `assert_type`
  - ma FP riaperti in:
    - `aliases_explicit.py`
    - `aliases_implicit.py`
    - `directives_version_platform.py`
    - `exceptions_context_managers.py`
    - `literals_interactions.py`
- Quindi:
  - non riprovare il fix suggerito in forma globale;
  - serve una versione piu stretta, locale a tuple/alias, oppure un confronto di equivalenza tipi piu preciso.


## Stato
TODO
