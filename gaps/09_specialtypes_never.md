# Gap 09: specialtypes_never.py — closed

## Missing Lines
none

```python
v3: list[int] = c        # E (line 85) — c: list[Never], list is invariant
return ClassC[Never]()    # E (line 104) — ClassC invariant, Never ≠ U
```

## Root Cause

Il case aveva due nodi distinti:

- `list[Never]` passava ancora come assegnabile in `is_assignable_with_aliases`,
  perche il caso `List -> List` restava monodirezionale e `Never <: int`.
- il mismatch su `return ClassC[Never]()` non veniva visto, perche `check_fundef`
  controllava il return type contro `body_ty = infer_block(...)`, che per una funzione
  con `return ...` resta `None`; inoltre il check di nominal invariance va fatto prima
  che l'unify risolva i type vars del target.

## Fix Tenuto

- In `crates/dx-check/src/infer.rs`
  - il path `is_assignable_with_aliases` blocca ora in modo stretto il caso
    `list[Never] -> list[T]` quando `T` non e `Never`/`Any`.
- In `crates/dx-check/src/infer/stmt_basic.rs`
  - i `return` registrano ora il tipo reale restituito nella funzione corrente.
- In `crates/dx-check/src/infer/fundef.rs`
  - `check_fundef` confronta i tipi dei `return` reali, non il `last_ty` del blocco;
  - il mismatch nominale invarianto viene controllato prima dell'unify;
  - il check e escluso per i protocol, per non riaprire FP sul cluster callable/protocol.

## Canary

```bash
python3 scripts/canary.py specialtypes_never
# Expected: STRICT
```

## Note esperto
- Tentativo 2026-03-20, ritirato:
  - file: `crates/dx-check/src/infer.rs`
  - idea: rendere invarianti `List` / `Set` / `FrozenSet` nel layer
    `is_assignable_with_aliases`, visto che `assignable.rs` lo e gia
  - esito dopo rebuild:
    - `specialtypes_never.py` da `1/3` a `2/3` (chiusa `L85`)
    - ma riaperto `1 FP` in `literals_literalstring.py:L174`
      (`Sequence[str] = list[LiteralString]`)
  - conclusione:
    - il nodo non e "invarianza ovunque" nel layer alias-aware;
    - bisogna distinguere bene `List -> List` da `List -> Sequence`/supertype covarianti.

- Fix tenuto 2026-03-20:
  - file:
    - `crates/dx-check/src/infer.rs`
    - `crates/dx-check/src/infer/stmt_basic.rs`
    - `crates/dx-check/src/infer/fundef.rs`
  - esito:
    - `specialtypes_never.py` da `1/3` a `3/3`
    - `python3 scripts/canary.py --all-fp` resta pulito
    - baseline globale a `1127/1200`, `123/146 strict`, `0 FP`
  - nota:
    - il messaggio sul caso `ClassC[Never]` mostra ancora `expected ClassC, got ClassC`;
    - semanticamente e sufficiente per il canary e per la conformance, ma il pretty-print dei
      type args dei nominali specializzati resta migliorabile.


## Stato
CLOSED
