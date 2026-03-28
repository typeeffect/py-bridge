# generics_basic.py

Stato:
- chiuso
- canary: `13/13`

Osservazioni:
- il cluster si e chiuso in due tranche separate:
  - metaclass generic path;
  - indexing su `Mapping` specializzati con ordine dei type params non banale.

Tentativi fatti:
- fix tenuti:
  - file: `crates/dx-check/src/infer/classdef.rs`
  - cambiamento:
    - `metaclass=GenericMeta[T]` viene rifiutato con errore esplicito
      (`generic metaclasses are not supported`)
  - effetto:
    - il missing su `GenericMeta[T]` e sparito
- fix finale:
  - file:
    - `crates/dx-check/src/declare.rs`
    - `crates/dx-check/src/infer/indexing.rs`
    - `crates/dx-check/src/infer.rs`
  - cambiamento:
    - l'ordine dei `type_params` dedotti da basi ora privilegia `Generic[...]`
      esplicito invece di raccogliere i `TypeVar` dai base classes in ordine
      di apparizione;
    - l'indexing runtime sui `Record` segue la lineage specializzata verso
      `Mapping`/`MutableMapping` e valida il tipo della key senza cambiare il
      tipo di ritorno della subscription
  - effetto:
    - `m1[0]` e `m2[0]` ora producono mismatch sul key type;
    - `generics_basic.py` passa a `STRICT 13/13`;
    - nessun FP nei canary sensibili:
      `aliases_explicit`, `aliases_implicit`, `directives_version_platform`,
      `exceptions_context_managers`, `literals_interactions`, `directives_assert_type`

File probabili:
- `crates/dx-check/src/infer/indexing.rs`
- `crates/dx-check/src/infer/expr_core.rs`
- `crates/dx-check/src/infer/classdef.rs`
- `crates/dx-check/src/infer/type_resolution.rs`

Prossima mossa:
- passare a un altro cluster aperto, con priorita a:
  - `directives_assert_type.py`
  - `classes_classvar.py`
  - `generics_syntax_infer_variance.py`
