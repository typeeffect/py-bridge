# Gap 03: aliases_recursive.py — 7 missing

## Missing Lines
38, 39, 50, 51, 52, 63, 69

Examples:
- `t7: RecursiveTuple = (1, [1])` — list not in RecursiveTuple
- `m7: RecursiveMapping = {"1": [1]}` — list not a valid Mapping value
- `g3: GenericTypeAlias1[str] = ["hi", [2.4]]` — float not in GenericTypeAlias1[str]

## Root Cause

`assignable.rs:328`: blanket container assignability:

```rust
(Type::List(_), _) | (_, Type::List(_)) => true,
```

Any `List` is assignable to anything and anything is assignable to `List`. This means `[1]` (list) passes against `RecursiveTuple = str | int | tuple[...]` because list matches the blanket rule.

Similarly for dict/Mapping at line 329-330.

## Fix

Replace blanket rules with proper invariant checking:

```rust
// Before
(Type::List(_), _) | (_, Type::List(_)) => true,

// After
(Type::List(a), Type::List(b)) => check(a, b, h) && check(b, a, h),  // invariant
(Type::List(_), _) => false,  // list not assignable to non-list
(_, Type::List(_)) => false,  // non-list not assignable to list
```

Same for Dict, Mapping.

## Risk

HIGH — this is the blanket rule that prevents many FP. Removing it will likely expose false positives on code where the checker doesn't fully resolve types. Need very careful testing.

## Canary

```bash
python3 scripts/canary.py aliases_recursive
# Expected: TP goes from 4 to 11
# ALSO run full conformance to check for new FP
```

## Note esperto
- La root cause proposta e coerente, ma tocca il punto piu pericoloso del checker.
- Non ci sono ancora tentativi validati su questo case-doc.
- Vincolo operativo:
  - qualsiasi patch qui va canary-first e full conformance subito dopo;
  - non fare broad replacement delle regole `List/Dict/Mapping` senza misurare FP immediatamente.


## Stato
TODO
