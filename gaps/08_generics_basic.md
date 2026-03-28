# Gap 08: generics_basic.py — 3 missing

## Missing Lines
157, 158, 208

```python
m1[0]  # E (line 157) — MyMap1[str, int], key is str, index is int
m2[0]  # E (line 158) — MyMap2[int, str], key is int... wait, reordered via Generic[V, K]
class GenericMetaInstance(metaclass=GenericMeta[T]):  # E (line 208) — generic metaclass
```

## Root Cause

### Lines 157-158
`infer/indexing.rs` — the index expression checker does not resolve the key type from Mapping-derived classes with specialized type args. `MyMap1` inherits `Mapping[K, V]` with `Generic[K, V]`, `MyMap2` inherits `Mapping[K, V]` with `Generic[V, K]` (reordered). The checker needs to:
1. Know that `MyMap1[str, int]` has key type `str`
2. Check that `0` (int) is not assignable to `str`

This requires resolving the generic base class specialization to find the effective `__getitem__` key type.

### Line 208
`infer/classdef.rs` — `metaclass=GenericMeta[T]` uses a subscripted generic as metaclass. The checker only validates TypedDict metaclass patterns (line ~779), not generic metaclass usage.

## Fix

### Lines 157-158
In `indexing.rs`, when handling `obj[index]`:
- Look up the class hierarchy for Mapping/dict bases
- Resolve the key type from the generic specialization
- Check that the index type is assignable to the key type

### Line 208
In `classdef.rs`, when processing `metaclass=...` keyword:
```rust
// After existing TypedDict metaclass check, add:
if let ExprKind::Index { obj, .. } = &metaclass_expr.kind {
    self.errors.push(TypeError::other(
        "generic metaclasses are not supported",
        metaclass_expr.span,
    ));
}
```

## Canary

```bash
python3 scripts/canary.py generics_basic
# Expected: TP from 10 to 13
```

## Note esperto
- Tenere separati i due sottocasi:
  - `m1[0]` / `m2[0]` sono indexing/generic base specialization
  - `GenericMeta[T]` e metaclass validation
- Non mischiarli nello stesso tentativo, altrimenti il blast radius cresce senza vantaggio.
- Fix entrato e validato su `L208`:
  - file: `crates/dx-check/src/infer/classdef.rs`
  - guard locale sul path `metaclass = ...`
  - se il valore del keyword `metaclass` e un `ExprKind::Index`, il checker emette:
    - `generic metaclasses are not supported`
- Esito:
  - `generics_basic.py` da `10/13` a `11/13`
  - nessun FP nuovo su `--all-fp`
- Rimangono aperti solo:
  - `m1[0]`
  - `m2[0]`
- Tentativo successivo ritirato:
  - file: `crates/dx-check/src/infer/indexing.rs`
  - idea: derivare `Mapping[K, V]` dalla lineage specializzata del record e fare key-check locale
  - esito:
    - `0 TP`
    - `0 FP`
  - conclusione:
    - il problema e piu a monte del path `indexing`, probabilmente nella forma del tipo annotato o nella propagazione dei type args.

- Tentativo 2026-03-20, ancora su `indexing.rs`, ritirato:
  - aggiunto helper locale per ricavare `(key_ty, value_ty)` da
    `specialized_record_lineage_types(...)` e fare il key-check prima del fallback
    sugli overload di `__getitem__`;
  - esito dopo rebuild:
    - `0 TP`
    - `0 FP`
  - conclusione:
    - anche con lineage specializzata disponibile, `infer_index_expr` non e il punto in cui
      si perde il vincolo;
    - il buco resta piu a monte del tipo che arriva all'indexing path oppure nel matching del
      method overload gia precedente.

- Diagnosi aggiuntiva 2026-03-20:
  - con strumentazione locale su `infer/indexing.rs`, per
    `m2: MyMap2[int, str]` il lineage osservato e:
    - `MyMap2[int, str]`
    - `Mapping[int, str]`
    - `Generic[str, int]`
  - quindi la specializzazione della base `Mapping[K, V]` sta gia arrivando falsata:
    dovrebbe essere `Mapping[str, int]`.
  - conclusione:
    - il nodo vero non e "indexing non vede il lineage";
    - il nodo vero e piu a monte, nell'ordine/propagazione dei type params della classe.

- Tentativo 2026-03-20, su `declare.rs` + `indexing.rs`, ritirato:
  - idea:
    - dare precedenza a `Generic[...]` nel derivare l'ordine dei type params di classe;
    - aggiungere key-check locale in `infer_index_expr` usando il lineage `Mapping[...]`.
  - esito:
    - `0 TP`
    - `0 FP`
  - conclusione:
    - anche correggendo quel path locale, `m1[0]` / `m2[0]` non si muovono ancora;
    - quindi serve una diagnosi ancora piu a monte sul modo in cui il checker materializza
      le firme indicizzabili dei mapping generici.


## Stato
TODO
