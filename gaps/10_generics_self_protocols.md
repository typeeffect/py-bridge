# Gap 10: generics_self_protocols.py — 2 missing

## Missing Lines
61, 64

```python
accepts_shape(bad_return_type)          # E (line 61) — set_scale returns int, not Self
accepts_shape(return_different_class)   # E (line 64) — set_scale returns wrong class
```

## Root Cause

`infer/protocols_core.rs`, function `protocol_supports_strict_instance_check` at line ~196.

When the protocol method has `Self` return type, `Self` is stored as a record reference to `ShapeProtocol`. At line ~205, `type_contains_record_name(&required, &proto_name)` returns `true`, causing `has_protocol_refs = true` at line ~210. The function then returns `false`.

This means the checker falls back to `instance_class_satisfies_protocol_shallow` (line ~1103), which only checks method names exist — NOT return type signatures.

## Fix

The issue is at the decision point around line 1088-1103 in `protocols_core.rs` or `calls.rs`:

```rust
// Current: falls through to shallow check when Self is in the protocol
let use_strict_instance_check = value_is_protocol
    || self.protocol_supports_strict_instance_check(proto_ty)
    || self.protocol_has_field_only_requirements(&proto_name);
```

Add: when protocol has methods with `Self` return types, still use strict check:

```rust
let has_self_return_methods = /* check if any protocol method returns Self */;
let use_strict_instance_check = value_is_protocol
    || self.protocol_supports_strict_instance_check(proto_ty)
    || self.protocol_has_field_only_requirements(&proto_name)
    || has_self_return_methods;
```

The strict check path already handles Self-substitution via `rebind_member_self_type` (line ~936), so the machinery exists.

Alternatively, modify `protocol_supports_strict_instance_check` to NOT disable strict checking when the protocol reference is `Self` — distinguish `Self` from other protocol-name references.

## Risk
Medium — the Self-type escape hatch was probably added to prevent FP. Need to verify that the strict check path correctly handles Self substitution without producing FP.

## Canary

```bash
python3 scripts/canary.py generics_self_protocols
# Expected: TP from 0 to 2
```

## Note esperto
- Ci sono gia stati tentativi preliminari su `Self`/protocols.
- Esito:
  - nessun TP netto immediato
  - patch ritirate
- Quindi la root cause qui resta una buona pista, ma non ancora validata.
- Se si torna su questo case:
  - fare prima un repro minimo sul path `strict` vs `shallow`;
  - verificare che `rebind_member_self_type` basti davvero a evitare FP.

- Tentativo 2026-03-20:
  - forzato `use_strict_instance_check` quando il protocollo ha metodi con return che
    contiene il nome del protocollo (`Self` rebound path);
  - file toccato: `crates/dx-check/src/infer/protocols_core.rs`.
- Esito:
  - `0 TP` su `generics_self_protocols.py`
  - riaperto `1 FP` in `protocols_recursive.py:L25`
  - patch ritirata subito.
- Conclusione:
  - non basta forzare il gate strict;
  - serve distinguere meglio `Self` dai protocol-recursive references reali.


## Stato
TODO
