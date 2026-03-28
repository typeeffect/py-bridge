# Gap 02: generics_scoping.py — 8 missing

## Missing Lines
15, 16, 19, 20, 49, 50, 53, 54

All are `assert_type` on generic function return values:
- `assert_type(fun_1(1), int)` and `assert_type(fun_1(1), Literal[1])` — one must error
- `assert_type(x.method(0, "abc"), str)` and `Literal["abc"]` variant

## Root Cause

Same cross-cutting issue as Gap 01. `assert_type_value_expr_supported` at `expr_support.rs:378-411`.

When value expression is a function call, the checker resolves the return type. If the return type is a `Type::Var(id)` still unresolved from generic instantiation, `assert_type_nested_supported` returns `false` (line ~335) → check silently skipped.

The return type of `fun_1(1)` should resolve to `int` (from TypeVar binding), but may remain as `Var(id)` at the point where assert_type runs.

## Fix

Two possible approaches:

1. **Resolve Var before checking**: In `assert_type_value_expr_supported`, resolve the return type through `self.subst.resolve_type()` before passing to `assert_type_supported`.

2. **Allow Var in assert_type_supported**: Treat resolved `Var` that maps to concrete types as supported.

## Canary

```bash
python3 scripts/canary.py generics_scoping
# Expected: TP goes from 11 to 19
```

## Note esperto
- Questo case condivide la stessa trappola di Gap 01.
- Un broadening globale di `assert_type` sulle union e stato gia provato e ritirato per FP.
- Quindi la linea corretta qui e:
  - non allargare `assert_type_supported` in modo generale;
  - capire se il return di `fun_1` / `method` resta `Var(id)` troppo a lungo;
  - provare una normalizzazione piu locale del valore di ritorno solo nel path di `assert_type` per generic calls gia specializzate.

- Tentativo 2026-03-20, ritirato:
  - file: `crates/dx-check/src/infer/expr_support.rs`
  - idea: nel gate `assert_type_value_expr_supported`, accettare `Call` con `func` ident o
    member quando `value_ty` e gia concreto/supportato, senza guardare il `ret` del binding
  - esito dopo rebuild:
    - `generics_scoping.py` da `11/19` a `13/19`
    - ma riaperti `2 FP` in `generics_basic.py`:
      - `assert_type(concat(m, m), str)`
      - `assert_type(concat(m, s), str)`
  - conclusione:
    - il broadening locale sui call concreti e ancora troppo largo;
    - va distinto il caso "return type generic non normalizzato" dal caso
      "subtipo nominale valido come `MyStr <: str`".


## Stato
TODO
