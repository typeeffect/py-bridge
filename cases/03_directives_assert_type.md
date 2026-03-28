# directives_assert_type.py

Stato:
- chiuso
- canary: `8/8`

Root cause:
- `assert_type` saltava i mismatch su union semplici come `int | str`
  perche `assert_type_supported(Type::Union(...))` resta intenzionalmente
  stretto e non copre questi casi.
- il broadening globale era gia stato scartato perche riapriva FP.

Fix applicato:
- in `crates/dx-check/src/infer/expr_support.rs`, `assert_type` ora apre
  un fast-path solo per identifier diretti che sono:
  - parametri annotati
  - con union "primitive-only"
  - non gia passati attraverso narrowing/control-flow flow-sensitive
- in `crates/dx-check/src/infer/control_flow.rs` i nomi coinvolti in
  narrowing vengono marcati come flow-sensitive per escluderli da questo
  fast-path stretto
- in `crates/dx-check/src/infer/fundef.rs` lo stato flow-sensitive viene
  scoped per funzione
- in `crates/dx-check/src/infer.rs` ci sono test mirati per:
  - mismatch su `a: int | str`
  - guardia anti-regressione sui parametri flow-sensitive
  - guardia anti-regressione su union complesse che devono restare escluse

Verifica:
- `directives_assert_type.py` -> `STRICT 8/8`
- canary sensibili ai vecchi FP ancora puliti:
  - `aliases_explicit.py`
  - `aliases_implicit.py`
  - `directives_version_platform.py` resta senza FP
  - `exceptions_context_managers.py`
  - `literals_interactions.py`

Note:
- la correzione separata nei parser dei `# E` degli script di scoring
  sistema tre falsi gap di harness (`classes_classvar`,
  `generics_syntax_infer_variance`, `generics_typevartuple_args`) ma non fa
  parte del fix semantico di questo case.

Storico:
- broadening globale o semi-globale delle union supportate da `assert_type`
  ha gia riaperto FP e non va ripetuto

File toccati:
- `crates/dx-check/src/infer/expr_support.rs`
- `crates/dx-check/src/infer/control_flow.rs`
- `crates/dx-check/src/infer/fundef.rs`
- `crates/dx-check/src/infer.rs`
