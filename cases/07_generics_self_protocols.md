# generics_self_protocols.py

Stato:
- aperto
- canary: `0/2`
- missing:
  - `L61 accepts_shape(bad_return_type)`
  - `L64 accepts_shape(return_different_class)`

Ipotesi:
- il problema sta nella compatibilita strutturale di callable o metodi che usano `Self` nel return;
- probabile dominio:
  - protocol conformance
  - callable return compatibility
  - binding di `Self` rispetto alla classe concreta ritornata

Tentativi fatti:
- tentativi su `Self` protocols non hanno dato TP netti immediati;
- ritirati per lasciare il tree pulito.

File probabili:
- `crates/dx-check/src/infer/protocols.rs`
- `crates/dx-check/src/infer/protocols_core.rs`
- `crates/dx-check/src/infer/callables.rs`

Da non fare:
- broad patch ai protocol return types senza canary dedicato.

Prossima mossa:
- riprodurre solo il mismatch tra class returned e `Self` atteso;
- verificare se il confronto passa per nominal subtyping o per protocol callable compatibility.
