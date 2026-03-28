# generics_defaults.py

Stato:
- chiuso
- canary: `7/7`

Contesto:
- il test copre l'uso opzionale del default di un `TypeVar` in funzioni quando il type parameter non e risolvibile.
- il checker ora tratta questo path come non supportato e segnala errore sulla call-site.

Osservazioni:
- il file gia prende i casi:
  - ordine dei default nei TypeVar;
  - compatibilita bound/default;
  - compatibilita constraints/default;
  - divieto dopo `TypeVarTuple`.
- quindi il buco e locale al fallback del type parameter default nel path di inference/call result.

File probabili:
- `crates/dx-check/src/infer.rs`
- `crates/dx-check/src/infer/generics.rs`
- `crates/dx-check/src/infer/calls.rs`
- `crates/dx-check/src/infer/constructors_core.rs` solo se emerge specializzazione indiretta

Tentativi fatti:
- fix tenuto:
  - file: `crates/dx-check/src/infer/expr_support.rs`
  - cambiamento:
    - `assert_type` ora accetta il confronto di call-results quando il `ret`
      dichiarato contiene un `TypeVar` frozen con default concreto, pur restando
      polimorfico nella firma del callee
  - effetto:
    - `L177 assert_type(func1(0), Any)` ora viene segnalato
    - canary salito da `5/7` a `6/7`
    - nessun FP riaperto nei canary sensibili:
      `aliases_explicit`, `aliases_implicit`, `directives_version_platform`,
      `exceptions_context_managers`, `literals_interactions`
- fix finale tenuto:
  - file:
    - `crates/dx-check/src/infer.rs`
    - `crates/dx-check/src/infer/calls.rs`
  - cambiamento:
    - `apply_simple_typevar_defaults_to_solved_return` ora restituisce anche se
      ha dovuto materializzare un default per un `TypeVar` rimasto insoluto;
    - sulle generic function calls, quando questo accade, il checker emette
      `defaulted type parameter could not be solved for this generic call`
  - effetto:
    - `L176 assert_type(func1(0), int)` entra via errore sulla call-site;
    - `generics_defaults.py` passa a `STRICT 7/7`;
    - `generics_defaults_referential.py` e
      `generics_defaults_specialization.py` restano `STRICT`;
    - nessun FP riaperto nei canary sensibili gia citati

Da non fare:
- broadening globale di `assert_type`, perche ha gia riaperto FP in altri file.

Prossima mossa:
- passare a un altro cluster aperto (`generics_basic` indexing oppure
  `directives_assert_type`) senza riaprire il gate globale di `assert_type`.
