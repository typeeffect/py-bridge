# Gap 07: literals_literalstring.py — CLOSED

## Missing Lines
None.

## Root Cause

### Line 133
Risolta.

Root cause:
- per i ctor con `__init__` esplicito, il checker costruiva il `result_ty`
  prima di aver unificato gli argomenti con la signature del constructor;
- quindi `Container(s)` arrivava come `Container` non specializzato, senza
  `__type_args__`, e l'assegnazione annotata non poteva far scattare il mismatch.

Fix entrato:
- `crates/dx-check/src/infer/constructors_core.rs`

Dettaglio:
- in `infer_explicit_init_ctor_call` il `result_ty` finale viene ora ricalcolato
  dopo `check_constructor_signature`, quindi gli argomenti possono inferire
  davvero i type args del `Record` restituito.

Esito:
- `literals_literalstring.py:L133` chiusa;
- il file minimo `Container[LiteralString] = Container(s: str)` ora produce errore;
- `python3 scripts/canary.py literals_literalstring` -> `8/9`, `0 FP`.

### Line 170
Risolta.

Root cause:
- il path di assignment annotata vedeva ancora `list[LiteralString]` come assegnabile a
  `list[str]` attraverso il controllo alias-aware;
- il guard `strict_container_type_mismatch` esisteva gia, ma applicarlo in modo cieco
  riapriva `Sequence[str] = val` perche `Sequence[...]` viene normalizzato vicino al path runtime.

## Fix

### Line 74
Risolta.

Fix entrato:
- `crates/dx-ir/src/uir.rs`
- `crates/dx-parser/src/parser.rs`
- `crates/dx-check/src/infer/expr_core.rs`
- `crates/dx-emit/src/python.rs`

Dettaglio:
- il lexer emetteva gia `TokenKind::Bytes`, ma il parser non aveva un ramo dedicato;
- il token cadeva nel fallback di recovery e diventava `ExprKind::Ident("b\"test\"")`;
- ora esiste `ExprKind::Bytes(Vec<u8>)`, inferito come `Type::Bytes` / `Literal[bytes]`.

Esito:
- `literals_literalstring.py:L74` chiusa;
- `python3 scripts/canary.py literals_literalstring` -> `7/9`, `0 FP`.

### Line 170
Fix entrato:
- `crates/dx-check/src/infer/stmt_assign.rs`

Dettaglio:
- aggiunto un gate sintattico `annot_spells_invariant_container(...)`;
- `strict_container_type_mismatch` viene ora applicato nel path di assignment annotata
  solo quando l’annotazione scrive davvero un container invariante (`list`, `dict`,
  `set`, `frozenset`);
- questo chiude `list[str] = list[LiteralString]` senza contaminare `Sequence[str]`.

Esito:
- `literals_literalstring.py` ora e `STRICT` (`9/9`);
- `python3 scripts/canary.py --all-fp` resta pulito;
- baseline globale a `1129/1200`.

## Risk
Chiuso.

## Canary

```bash
python3 scripts/canary.py literals_literalstring
# Current: STRICT (9/9), 0 FP
```

## Note esperto
- C'e gia stata una tranche `LiteralString` non validata in passato.
- Esito:
  - non stabile
  - ritirata interamente
- Non ripetere broadening ingenui su `LiteralString ~ str`.
- Se si torna qui, separare nettamente:
  - invariance dei container
  - propagation in assignment
- Eseguire sempre canary dedicato piu `--all-fp`.

- Tranche valida del 2026-03-20:
  - introdotto `ExprKind::Bytes(Vec<u8>)`;
  - aggiunto parse vero di `TokenKind::Bytes`;
  - sistemato match esaustivo in `crates/dx-emit/src/python.rs`;
  - nessun FP nuovo.

- Fix tenuto 2026-03-20 su `L133`:
  - file: `crates/dx-check/src/infer/constructors_core.rs`
  - esito:
    - `literals_literalstring.py` da `7/9` a `8/9`
    - baseline globale a `1128/1200`
    - `--all-fp` resta pulito

- Tentativo 2026-03-20 su `L170`, ritirato:
  - file: `crates/dx-check/src/infer/stmt_assign.rs`
  - idea: riusare in assignment annotata
    - `strict_container_type_mismatch`
    - `specialized_base_assignability_conflict`
  - esito:
    - `9/9` sul canary
    - ma riaperto `1 FP` a `L174`:
      `Sequence[str] = val  # OK`
  - conclusione:
    - non basta copiare i guard rail delle call nel path assignment;
    - il fix per `L170` deve distinguere `list -> list` da `list -> Sequence`.

- Fix tenuto 2026-03-20 su `L170`:
  - file: `crates/dx-check/src/infer/stmt_assign.rs`
  - idea:
    - usare `strict_container_type_mismatch` solo quando la sintassi annotata
      spell-a davvero un container invariante;
    - evitare il path `Sequence` / `Mapping`
  - esito:
    - `literals_literalstring.py` -> `STRICT`
    - `--all-fp` pulito
    - baseline globale a `1129/1200`


## Stato
CLOSED
