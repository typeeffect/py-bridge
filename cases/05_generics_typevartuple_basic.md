# generics_typevartuple_basic.py

Stato:
- chiuso
- canary: `15/15`

Diagnosi finale:
- il checker segnalava gia il mismatch di `v6`, ma sulla riga iniziale dello
  statement multilinea.
- l’harness locale contava invece entrambe le righe con `# E[v6]` come due
  aspettative indipendenti, ignorando che la label identifica un unico errore
  logico.

Fix applicato:
- negli script di scoring:
  - `scripts/expected_markers.py`
  - `scripts/canary.py`
  - `scripts/conformance.py`
  - `scripts/dashboard.py`
  - `scripts/analyzer.py`
- i marker `# E[label]` ora vengono collassati per label in un’unica
  aspettativa, e restano ignorati sulle righe interamente commentate.

Verifica:
- `generics_typevartuple_basic.py` -> `STRICT 15/15`
- regressioni etichettate ricontrollate su casi con molte label:
  - `generics_defaults.py`
  - `classes_override.py`
  - `overloads_definitions.py`
  - `typeddicts_extra_items.py`
  - `tuples_unpacked.py`
  tutte restano `STRICT`

Note:
- non era necessario un fix semantico nel checker per questo case
- il delta e interamente di misurazione, ma corregge recall reale del dashboard
