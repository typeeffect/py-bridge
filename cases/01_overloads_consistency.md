# overloads_consistency.py

Stato:
- chiuso
- canary: `STRICT 4/4`
- effetto globale ultimo verificato: baseline salita a `1124 / 1200`

Root cause:
- gli overload top-level venivano registrati due volte:
  - una volta nel declaration pass;
  - una volta in `check_decorated_stmt`.
- questo faceva saltare il gate in `validate_overloads` perche `metas.len() == count` non era piu vero.

Fix entrato:
- file: `crates/dx-check/src/infer/stmt_decorated.rs`
- cambiamento:
  - gli overload vengono registrati nel pass `infer` solo se `self.in_class_body`;
  - per i top-level ci si affida ai dati gia caricati dal declaration pass.

Verifica:
- `python3 scripts/canary.py overloads_consistency` -> strict
- `python3 scripts/canary.py --all-fp` -> nessun FP
- `python3 scripts/conformance.py /tmp/typing-conformance/conformance/tests/ --verbose`

Note:
- non reintrodurre mai la doppia registrazione top-level;
- per i metodi di classe, la registrazione locale resta necessaria per il path `validate_overloads(&class.body, false)`.
