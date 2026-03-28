# Gap 05: generics_type_erasure.py — 5 missing

## Missing Lines
42, 43, 44, 45, 46

```python
Node[int].label = 1  # E  (line 42)
Node[int].label      # E  (line 43)
Node.label = 1       # E  (line 44)
Node.label           # E  (line 45)
type(n1).label       # E  (line 46)
```

## What They Test

Instance attributes (`label: T` assigned in `__init__`) should NOT be accessible on the class object or parameterized class reference. Only ClassVar attributes are accessible on the class.

## Root Cause

`infer/member_access.rs` — the member access checker does not distinguish:
- Instance attribute access: `n1.label` → OK
- Class-level attribute access: `Node.label` → ERROR (label is instance-only)
- Parameterized class: `Node[int].label` → ERROR
- type() result: `type(n1).label` → ERROR

Currently all member access goes through the same path without checking if the receiver is a class object vs instance.

## Fix

In `member_access.rs`, when the receiver type is `Type::TypeType(...)` (class object):

```rust
// After resolving the member, check if it's a ClassVar
if matches!(resolved_obj, Type::TypeType(_)) {
    if let Some(class_info) = self.class_infos.get(class_name) {
        if let Some(member) = class_info.fields.get(field) {
            if !member.is_classvar {
                return Err(TypeError::other(
                    format!("cannot access instance attribute '{}' on class object", field),
                    span,
                ));
            }
        }
    }
}
```

For `Node[int]`, the expression `Node[int]` is an `Index` that evaluates to a TypeType. For `type(n1)`, the call to `type()` returns a TypeType.

## Canary

```bash
python3 scripts/canary.py generics_type_erasure
# Expected: TP goes from 2 to 7
```

## Note esperto
- Questo case resta interessante perche e locale e required-only.
- Tentativo 2026-03-20, ritirato:
  - path toccati: `member_access.rs` e `stmt_assign.rs`
  - idea: su `TypeType(...)` permettere solo `ClassVar` per field access e assignment
  - esito:
    - `0 TP` su `generics_type_erasure.py`
    - `0 FP`
  - conclusione:
    - il buco non passa dal solo path `TypeType(...)`;
    - `Node` / `Node[int]` stanno sfuggendo prima di quel ramo.

- Tentativo 2026-03-20, ritirato:
  - path toccati: `expr_core.rs` e `stmt_assign.rs`
  - idea: bypass diretto per `class_symbol_expr_name(...)`, trattando `Node` e `Node[int]`
    come class object nel member/assign path
  - esito:
    - `0 TP`
    - riaperto `1 FP` in `enums_expansion.py` su `Answer.Yes`
  - conclusione:
    - il canale enum e quello pericoloso;
    - non ripetere broad guard sui class symbol senza separare esplicitamente enum vs classi ordinarie.

- Tentativo 2026-03-20, ritirato:
  - path toccati: `expr_core.rs`, `member_access.rs`, `stmt_assign.rs`
  - idea: usare il record d'istanza sintetizzato (`nominal_record_type` /
    `specialized_nominal_record_type`) per riconoscere `label` come instance field anche quando
    il class symbol degrada altrove
  - esito:
    - `0 TP`
    - riaperto di nuovo `1 FP` in `enums_expansion.py` su `Answer.Yes`
  - conclusione:
    - anche il record d'istanza sintetizzato intercetta ancora il canale enum;
    - prima di riprovare serve una separazione esplicita e verificata tra enum members e
      instance fields ordinari.
- Tentativo 2026-03-20, ritirato:
  - path toccati: `expr_core.rs`, `member_access.rs`, `stmt_assign.rs`
  - idea: combinare un gate stretto `class_symbol_expr_name(...)` solo per classi non-enum
    con il ramo `TypeType(...)` per coprire `type(n1).label`
  - esito:
    - `0 TP`
    - `0 FP`
  - conclusione:
    - neppure il discriminante `class symbol non-enum + TypeType` intercetta il canale reale;
    - il bug sta ancora piu a monte, probabilmente nel binding/runtime shape di `Node`,
      `Node[int]` o `type(n1)` prima che il member access arrivi ai branch attesi.
- Prima mossa consigliata:
  - verificare il binding reale del class symbol (`Node`) e del class symbol parametrizzato
    prima di `member_access`;
  - trovare un discriminante locale che escluda esplicitamente gli enum dal path.


## Stato
TODO
