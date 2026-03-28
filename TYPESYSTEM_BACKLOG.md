# dx Type Checker Backlog

Backlog operativa orientata a massimizzare il recall mantenendo `0 false positives` e senza introdurre nuove regressioni nelle suite Rust e integration.

## Vincoli di validazione

Entrambe le suite devono continuare a rispettare i vincoli correnti:

1. `cargo test -p dx-parser`: tutto verde
2. `cargo test -p dx-emit`: tutto verde
3. `cargo test -p dx-cli`: tutto verde
4. `cargo test -p dx-check`: non oltre gli 8 failure gia noti
5. `cargo build --release -p dx-cli`: build ok
6. `DX=target/release/dx-cli python3 scripts/conformance.py`: `Unexpected (false positives): 0`

## 1. Baseline unica e harness di verifica

### Task 1.1: fissare baseline reale
- Obiettivo: allineare i numeri discordanti tra handoff, roadmap e conformance plan.
- File: nessuno o solo doc di tracking.
- Azione:
  - eseguire tutte le suite
  - salvare:
    - recall / strict / lenient
    - lista degli 8 failure noti di `dx-check`
    - eventuali top file con piu missing errors
- Rischio regressione: nullo
- Test:
  - tutta la checklist completa
- Done when:
  - esiste un riferimento unico da usare per tutte le fasi successive

### Task 1.2: classificazione dei missing per categoria
- Obiettivo: evitare lavoro cieco.
- File: eventuale script/report in `scripts/` o doc.
- Azione:
  - raggruppare i missing per:
    - builtins
    - generics/variance
    - overloads
    - dataclass
    - enum
    - namedtuple
    - protocol signatures
    - assert_type
- Rischio regressione: nullo
- Test:
  - nessuno oltre build se aggiungi script/doc
- Done when:
  - ogni task successivo ha un set di file conformance da usare come canary

## 2. Builtins a basso rischio

Questa e la prima tranche da fare perche riduce `Unknown` senza toccare ancora le parti piu fragili.

### Task 2.1: censire builtins che oggi tornano `Unknown`
- Obiettivo: confermare quali builtins sono hardcoded in [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs).
- File: [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Azione:
  - elencare tutti i case builtin attuali
  - segnare quelli a basso rischio: `iter`, `next`, `enumerate`, `reversed`, `sorted`
- Rischio regressione: basso
- Test:
  - `cargo test -p dx-check`
- Done when:
  - esiste una lista ordinata di builtin da implementare

### Task 2.2: tipizzare `iter()`
- Obiettivo: `iter(list[T]) -> iterator[T]` o equivalente interno prudente.
- File:
  - [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
  - forse [types.rs](/home/frapas/dx-lang/dx-04/crates/dx-ir/src/types.rs) se manca una rappresentazione utile
- Azione:
  - introdurre solo i casi sicuri
  - fallback a `Unknown` nei casi non riconosciuti
- Rischio regressione: basso
- Canary:
  - test conformance che usano iterazione semplice
- Test:
  - `cargo test -p dx-check`
  - `cargo test -p dx-cli`
  - conformance
- Stop/rollback:
  - se compare anche 1 FP inatteso, rollback o fallback piu aggressivo a `Unknown`

### Task 2.3: tipizzare `next()`
- Obiettivo: estrarre il tipo elemento da iterator/iterable riconosciuti.
- File: [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Azione:
  - supportare solo i casi con tipo elemento noto
  - niente deduzioni speculative
- Rischio regressione: basso-medio
- Canary:
  - conformance con `next`, iteratori, generator-like semplici
- Test:
  - `cargo test -p dx-check`
  - conformance
- Stop/rollback:
  - se rompe overload o arity indirettamente

### Task 2.4: tipizzare `enumerate()`
- Obiettivo: restituire un iterable/iterator di `tuple[int, T]`.
- File: [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Rischio regressione: basso
- Canary:
  - tuple unpacking
  - loop typing
- Test:
  - `cargo test -p dx-check`
  - `cargo test -p dx-cli`
  - conformance

### Task 2.5: tipizzare `reversed()` e `sorted()`
- Obiettivo:
  - `reversed(iterable[T]) -> iterable[T]`
  - `sorted(iterable[T]) -> list[T]`
- File: [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Rischio regressione: medio
- Note:
  - fare `sorted` in modo conservativo, senza inferenza avanzata su `key=`
- Test:
  - checklist completa se entra in piu file conformance
- Done when:
  - migliorano TP e restano `0 unexpected FP`

## 3. Fix mirati overload/Union

Questa e una slice piccola ma ad alto valore.

### Task 3.1: correggere matching overload con argomenti `Union`
- Obiettivo: passare da semantica `ANY-member` a `ALL-members` dove richiesto dal suite.
- File:
  - [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
  - forse [assignable.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/assignable.rs)
- Azione:
  - limitare il cambiamento al ramo overload resolution
  - non cambiare globalmente `is_assignable` se non serve
- Rischio regressione: medio
- Canary:
  - `overloads_*`
  - il caso persistente menzionato `overloads_evaluation.py:235`
- Test:
  - `cargo test -p dx-check`
  - conformance verbose sui file overload
  - conformance completa
- Stop/rollback:
  - se aumentano FP negli overload evaluation tests

### Task 3.2: consolidare scelta `best overload`
- Obiettivo: se piu overload matchano, non scegliere in modo troppo permissivo.
- File: [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Azione:
  - introdurre ordinamento/filtri minimi solo nei casi gia ben modellati
- Rischio regressione: medio-alto
- Test:
  - conformance overload files
  - checklist completa

## 4. Varianza minima e generics conservativi

Niente rewrite completo all'inizio. Solo regole che danno segnale forte.

### Task 4.1: parse `covariant=True` / `contravariant=True` da `TypeVar()`
- Obiettivo: riempire davvero `TypeVarDef.variance`.
- File:
  - [declare.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/declare.rs)
  - [types.rs](/home/frapas/dx-lang/dx-04/crates/dx-ir/src/types.rs)
- Rischio regressione: basso
- Test:
  - `cargo test -p dx-check`
  - eventuali unit test nuovi mirati
- Done when:
  - la metadata di varianza e disponibile e non cambia comportamento da sola

### Task 4.2: applicare varianza solo nei container/class generic gia affidabili
- Obiettivo: controllare assignability di generic classes dove i type params sono noti.
- File: [assignable.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/assignable.rs)
- Azione:
  - covariant / contravariant / invariant
  - fallback a comportamento attuale se manca informazione
- Rischio regressione: medio
- Canary:
  - `generics_*`
  - `callables_*`
- Test:
  - `cargo test -p dx-check`
  - conformance sui generics
  - conformance completa

### Task 4.3: bounded/constrained TypeVar nei casi semplici
- Obiettivo: usare i bound in solver/assignability senza introdurre pollution.
- File:
  - [solver.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/solver.rs)
  - [subst.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/subst.rs)
- Rischio regressione: medio-alto
- Canary:
  - `generics_syntax_scoping.py:67`
- Test:
  - `cargo test -p dx-check`
  - conformance sui generics scoping/bounds
- Stop/rollback:
  - al primo segnale di nuova TypeVar pollution

## 5. Protocol signatures

Qui il rischio e emettere errori in piu. Serve mano leggera.

### Task 5.1: confronto firme metodo-metodo per Protocol
- Obiettivo: non limitarsi a "metodo esiste", ma confrontare firma quando entrambe sono concrete.
- File: [assignable.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/assignable.rs)
- Azione:
  - controllare arity e compatibilita param/ret solo per `Fun` concreti
  - se uno dei due lati e `Unknown`, non emettere errore
- Rischio regressione: medio-alto
- Canary:
  - `protocols_*`
- Test:
  - `cargo test -p dx-check`
  - conformance protocol files
  - conformance completa

### Task 5.2: distinguere meglio attributo vs metodo
- Obiettivo: evitare falsi positivi strutturali.
- File:
  - [assignable.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/assignable.rs)
  - [types.rs](/home/frapas/dx-lang/dx-04/crates/dx-ir/src/types.rs) se servono metadati
- Rischio regressione: medio
- Test:
  - stessi del task 5.1

## 6. Dataclass minima

Questa e probabilmente la miglior special form da fare per prima.

### Task 6.1: riconoscere `@dataclass` nel pass di dichiarazione
- Obiettivo: marcare classi dataclass e raccogliere fields annotati.
- File: [declare.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/declare.rs)
- Rischio regressione: basso
- Test:
  - `cargo test -p dx-check`
  - `cargo test -p dx-cli`

### Task 6.2: sintetizzare `__init__` minimo per dataclass
- Obiettivo: generare costruttore con parametri dai field richiesti.
- File:
  - [declare.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/declare.rs)
  - [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Azione:
  - prima versione: solo campi annotati normali
  - ignorare inizialmente edge case complessi
- Rischio regressione: medio
- Canary:
  - `dataclasses_*`
- Test:
  - `cargo test -p dx-check`
  - conformance dataclass files
  - checklist completa

### Task 6.3: controllare arity e tipi del costruttore dataclass
- Obiettivo: trasformare la sintesi in errori reali dove sicuro.
- File: [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Rischio regressione: medio
- Test:
  - stessi del task 6.2

## 7. Enum e NamedTuple minimi

Solo dopo dataclass.

### Task 7.1: supporto base Enum
- Obiettivo: tracciare membri e valore base in modo sufficiente a evitare `Unknown` ovunque.
- File:
  - [declare.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/declare.rs)
  - [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Rischio regressione: medio
- Canary:
  - `enums_*`
- Test:
  - `cargo test -p dx-check`
  - conformance enum files

### Task 7.2: supporto base NamedTuple
- Obiettivo: sintetizzare fields e costruttore.
- File:
  - [declare.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/declare.rs)
  - [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Rischio regressione: medio
- Canary:
  - `namedtuples_*`
- Test:
  - `cargo test -p dx-check`
  - conformance namedtuple files
  - checklist completa

## 8. I due false positive persistenti

Questo e un gate prima di aprire `assert_type`.

### Task 8.1: isolare `generics_syntax_scoping.py:67`
- Obiettivo: capire dove avviene la TypeVar pollution.
- File probabili:
  - [solver.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/solver.rs)
  - [subst.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/subst.rs)
  - [unifier.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/unifier.rs)
- Rischio regressione: medio-alto
- Test:
  - unit test nuovo riproduttivo
  - conformance file singolo
- Done when:
  - il caso e coperto con test dedicato

### Task 8.2: isolare `overloads_evaluation.py:235`
- Obiettivo: correggere inferenza errata su ritorno variadico.
- File:
  - [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
  - [solver.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/solver.rs)
- Rischio regressione: medio-alto
- Test:
  - unit test riproduttivo
  - conformance file singolo
- Done when:
  - il false positive sparisce senza degradare recall altrove

## 9. `assert_type` unblock

Solo dopo task 8.

### Task 9.1: rimuovere guard su variabili non annotate quando il tipo e concreto
- Obiettivo: far scattare `assert_type` anche fuori dal sottoinsieme attuale.
- File: [infer.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/infer.rs)
- Azione:
  - aprire gradualmente:
    - prima variabili non annotate ma concrete
    - poi call results concreti
    - poi union/record se sicuro
- Rischio regressione: alto
- Canary:
  - tutti gli `assert_type_*`
- Test:
  - conformance `assert_type` files
  - conformance completa
  - checklist completa
- Stop/rollback:
  - qualunque FP nuovo

## 10. Stubs minimi bundled

Questo e grande, quindi va spezzato.

### Task 10.1: infrastruttura stub loader minimale
- Obiettivo: caricare stubs bundled senza introdurre resolver complesso.
- File:
  - nuovo `resolver.rs` o equivalente
  - [pyi_parser.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/pyi_parser.rs)
  - [declare.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/declare.rs)
- Rischio regressione: medio
- Test:
  - `cargo test -p dx-check`
  - `cargo test -p dx-cli`

### Task 10.2: `builtins.pyi` minimale bundled
- Obiettivo: spostare i builtin piu affidabili da hardcoded logic a dichiarazioni stub.
- File:
  - stubs nuovi
  - [declare.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/declare.rs)
- Rischio regressione: medio
- Note:
  - farlo solo dopo che i builtin chiave hardcoded sono stabilizzati
- Test:
  - checklist completa

### Task 10.3: `typing.pyi` minimale bundled
- Obiettivo: sbloccare import e forme standard senza dipendere da tutto typeshed.
- File:
  - stubs nuovi
  - [pyi_parser.rs](/home/frapas/dx-lang/dx-04/crates/dx-check/src/pyi_parser.rs)
- Rischio regressione: medio-alto
- Test:
  - conformance subset typing imports
  - checklist completa

## Ordine raccomandato

1. Baseline
2. Builtins semplici
3. Overload/Union fix
4. Varianza minima
5. Protocol signatures
6. Dataclass minima
7. Enum minima
8. NamedTuple minima
9. Fix 2 FP persistenti
10. `assert_type` unblock
11. Stub loader + stubs bundled

## Template per ogni task

Per evitare deriva, usare sempre questa mini-checklist:

1. definire 1-3 file conformance canary
2. implementare con fallback a `Unknown` nei casi dubbi
3. aggiungere test riproduttivo locale se possibile
4. eseguire:
   - `cargo test -p dx-parser`
   - `cargo test -p dx-emit`
   - `cargo test -p dx-cli`
   - `cargo test -p dx-check`
   - `cargo build --release -p dx-cli`
   - `DX=target/release/dx-cli python3 scripts/conformance.py`
5. accettare la modifica solo se:
   - nessun nuovo failure
   - `dx-check` resta a massimo 8 failure noti
   - `Unexpected (false positives): 0`
