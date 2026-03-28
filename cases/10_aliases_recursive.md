# aliases_recursive.py

Stato:
- aperto
- canary: `4/11`
- missing rimasti:
  - tuple ricorsive invalide
  - recursive mapping invalidi
  - generic alias ricorsivi non coerenti

Osservazioni:
- e un cluster con payoff alto, ma non e un one-liner;
- tocca recursive alias expansion e compatibilita di assegnazione.

Tentativi fatti:
- nessun fix utile tenuto ancora in questo case-doc

File probabili:
- `crates/dx-check/src/infer/type_resolution.rs`
- `crates/dx-check/src/infer.rs`
- `crates/dx-check/src/assignable.rs`

Prossima mossa:
- partire dal primo tuple case;
- verificare se l'alias viene espanso correttamente oppure se il check degrada a `Unknown`.
