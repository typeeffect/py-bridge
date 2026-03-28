# Conformance Gaps — Analysis for Expert

Baseline corrente verificata:
- recall: `94.1%` (`1129/1200`)
- lenient: `146/146`
- strict: `124/146`
- false positives: `0`
- false negatives residui: `71`

Target: `95%` (`1140/1200`) -> servono `+11 TP` netti.

## Recent Wins

- `overloads_consistency.py` chiuso completamente fuori da questi 10 dossier.
- Root cause risolto:
  - doppia registrazione degli overload top-level;
  - declaration pass + `check_decorated_stmt` li inserivano entrambi.
- Fix entrato:
  - `crates/dx-check/src/infer/stmt_decorated.rs`
  - gli overload vengono registrati nel pass `infer` solo quando `self.in_class_body`.
- Delta:
  - `+4 TP`
  - nessun FP nuovo.

- `generics_basic.py:L208` chiuso nel dossier [08_generics_basic](08_generics_basic.md).
- Root cause risolto:
  - il checker non rifiutava `metaclass=GenericMeta[T]`.
- Fix entrato:
  - `crates/dx-check/src/infer/classdef.rs`
  - guard stretto sul keyword `metaclass` quando il valore e un `ExprKind::Index`.
- Delta:
  - `+1 TP`
  - nessun FP nuovo.

- `specialtypes_never.py` chiuso completamente nel dossier [09_specialtypes_never](09_specialtypes_never.md).
- Root cause risolta:
  - `list[Never]` passava ancora come assegnabile in `is_assignable_with_aliases`;
  - il mismatch di ritorno su nominali invarianti veniva controllato sul `body_ty`
    del blocco, che per `return ...` arrivava come `None`.
- Fix entrati:
  - `crates/dx-check/src/infer.rs`
  - `crates/dx-check/src/infer/stmt_basic.rs`
  - `crates/dx-check/src/infer/fundef.rs`
- Delta:
  - `+1 TP` netto globale
  - nessun FP nuovo.

- `literals_literalstring.py:L133` chiuso nel dossier [07_literals_literalstring](07_literals_literalstring.md).
- Root cause risolta:
  - per i ctor con `__init__` esplicito, `infer_explicit_init_ctor_call` costruiva
    il `result_ty` prima della validazione firma/argomenti;
  - quindi i type args inferiti dagli argomenti non finivano nel `Record` ritornato.
- Fix entrato:
  - `crates/dx-check/src/infer/constructors_core.rs`
  - il `result_ty` specializzato viene ora ricalcolato dopo `check_constructor_signature`.
- Delta:
  - `+1 TP` netto globale
  - nessun FP nuovo.

- `literals_literalstring.py:L170` chiuso nel dossier [07_literals_literalstring](07_literals_literalstring.md).
- Root cause risolta:
  - il guard di mismatch invarianto sui container non veniva applicato in assignment annotata
    con sufficiente precisione;
  - la variante larga riapriva `Sequence[str]`, quindi serviva un gate sintattico.
- Fix entrato:
  - `crates/dx-check/src/infer/stmt_assign.rs`
  - `strict_container_type_mismatch` ora scatta solo per annotazioni che spellano
    davvero container invarianti (`list`, `dict`, `set`, `frozenset`).
- Delta:
  - `+1 TP` netto globale
  - nessun FP nuovo.

## Recent Failed Attempts

- `typeddicts_alt_syntax.py:L44`
  - tentativo: degradare il functional `TypedDict` con keyword fields nel declaration pass;
  - esito: regressione del canary da `6/7` a `5/7`;
  - stato: ritirato.

- `constructors_consistency.py`
  - tentativo: allargare il check `__new__`/`__init__` rimuovendo il gate
    `explicit_new_returns_instance`;
  - esito: `0 TP` netti;
  - stato: ritirato.

- `directives_assert_type.py`
  - tentativo: broadening locale per ident con union annotata;
  - esito: riaperta la stessa famiglia di FP della broad patch globale;
  - stato: ritirato.

- `generics_defaults.py:L177`
  - tentativo: nel path `assert_type`, far ereditare ai return `TypeVar` il `default`
    supportato;
  - esito: riaperta la stessa famiglia di FP del broadening `assert_type`:
    `aliases_*`, `directives_version_platform.py`, `exceptions_context_managers.py`,
    `literals_interactions.py`;
  - stato: ritirato.

## Cross-Cutting Issues

Three systemic problems underlie most gaps:

1. **`assert_type_supported` over-filters Union types** (`expr_support.rs:365`): requires a Tuple member in union, silently disabling `assert_type` for many union types. Affects gaps 01, 02.

   Important note:
   - una patch globale che rimuove questo filtro e stata gia provata;
   - ha dato TP, ma ha riaperto FP in:
     - `aliases_explicit.py`
     - `aliases_implicit.py`
     - `directives_version_platform.py`
     - `exceptions_context_managers.py`
     - `literals_interactions.py`
   - quindi non va piu riprovata in forma globale.

2. **Blanket container assignability** (`assignable.rs:328-330`): `List`, `Dict`, `Mapping` are all blanket `=> true`, disabling invariance checking. Affects gaps 03, 07, 09.

   Important note:
   - questa resta una buona ipotesi tecnica;
   - ma toccarla in modo globale e ad alto rischio FP e va fatta solo con canary dedicati e full conformance subito dopo.

3. **Protocol Self-type disables strict checking** (`protocols_core.rs:210-211`): protocol methods with `Self` return types cause strict protocol check to be skipped. Affects gap 10.

   Important note:
   - tentativi preliminari sul cluster `Self`/protocols non hanno ancora dato TP netti;
   - non c'e ancora un fix validato.

## Gap Index

| # | File | Missing | Potential TP | Difficulty | Status |
|---|------|---------|-------------|------------|--------|
| 01 | [tuples_type_compat](01_tuples_type_compat.md) | 13 | 13 | Medium | TODO |
| 02 | [generics_scoping](02_generics_scoping.md) | 8 | 8 | Medium | TODO |
| 03 | [aliases_recursive](03_aliases_recursive.md) | 7 | 7 | Hard | TODO |
| 04 | [generics_typevartuple_spec](04_generics_typevartuple_spec.md) | 6 | 6 | Hard | TODO |
| 05 | [generics_type_erasure](05_generics_type_erasure.md) | 5 | 5 | Medium | TODO |
| 06 | [directives_version_platform](06_directives_version_platform.md) | 4 | 4 | Low (optional) | TODO |
| 07 | [literals_literalstring](07_literals_literalstring.md) | 0 | 0 | Medium | CLOSED |
| 08 | [generics_basic](08_generics_basic.md) | 3 | 3 | Medium | TODO |
| 09 | [specialtypes_never](09_specialtypes_never.md) | 2 | 2 | Medium | TODO |
| 10 | [generics_self_protocols](10_generics_self_protocols.md) | 2 | 2 | Medium | TODO |

**Total potential: 53 TP** (ampiamente sufficiente per 95%)

## Quick Win Strategy

Piano pragmatico:
- NON riprovare la broad patch globale su `assert_type` unions.
- Preferire fix locali o semi-locali che non contaminino altri canary.
- Trattare la blanket container assignability come workstream separato ad alto rischio.
