# specialtypes_never.py

Stato:
- aperto
- canary: `1/3`
- missing:
  - `L85 v3: list[int] = c`
  - `L104 return ClassC[Never]()`

Osservazioni:
- case piccolo ma non banale;
- il primo FN sembra di assegnabilita/variance con `Never`;
- il secondo sembra legato a semantica costruttore o specializzazione con `Never`.

Tentativi fatti:
- un tentativo diretto "carroarmato" non ha prodotto TP netti;
- patch ritirata, nessuna modifica utile tenuta.

File probabili:
- `crates/dx-check/src/assignable.rs`
- `crates/dx-check/src/infer.rs`
- `crates/dx-check/src/infer/constructors_core.rs`

Da non fare:
- broadening cieco di `Never` senza canary FP, perche il rischio di regressioni su subtype checking e alto.

Prossima mossa:
- isolare il caso `v3` con un repro minimo;
- verificare se `Never` viene trattato come bottom coerente nei container nominali;
- poi verificare il path costruttore sul caso `ClassC[Never]`.
