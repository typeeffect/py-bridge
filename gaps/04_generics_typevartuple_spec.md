# Gap 04: generics_typevartuple_specialization.py — 6 missing

## Missing Lines
109, 110, 121, 122, 127, 163

## What They Test

- L109-110: `IntTupleGeneric[*Ts]` — unpacking TypeVarTuple where a regular TypeVar is expected
- L121-122: `tuple[T1, *Ts, T2, *Ts]` — two unpacked items in same tuple (invalid)
- L127: `TA7[int]` — too few type args for `tuple[*Ts, T1, T2]` (needs at least 2)
- L163: `TA12 = TA11[*Ts2]` — TypeVarTuple can't fill regular TypeVar slot

## Root Cause

`type_resolution.rs` and `generics.rs` — no validation for:
1. TypeVarTuple unpacking at positions that correspond to regular TypeVar params
2. Multiple `*` unpacks in same tuple type expression
3. Minimum type argument count from non-variadic params

## Fix

In `type_resolution.rs`, when resolving tuple `Subscript`:

```rust
// Add validation in resolve_tuple_annotation or resolve_type_annot Subscript handler:

// 1. Count unpacked items
let unpack_count = args.iter().filter(|a| is_unpack(a)).count();
if unpack_count > 1 {
    self.errors.push(TypeError::other("tuple cannot have multiple unpacked items", annot.span));
}

// 2. For alias specialization, validate TypeVarTuple at correct positions
// Check that *Ts only appears where the alias definition has a TypeVarTuple param
```

## Difficulty
Hard — requires understanding alias parameter mapping and variadic type resolution.

## Canary

```bash
python3 scripts/canary.py generics_typevartuple_specialization
# Expected: TP goes from 0 to 6
```

## Note esperto
- Da distinguere da `generics_typevartuple_basic.py:45`.
- Su `typevartuple_basic` e gia stato provato un recupero nel risultato costruttore:
  - helper su `constructors_core.rs`
  - nessun TP netto
  - patch ritirata.
- Non ripartire da quella stessa idea senza un repro piu preciso sul punto in cui si perdono i type args.


## Stato
TODO
