# DX_04 Type System Status And Roadmap

## 1. Executive Summary

`dx_04` contiene un type checker Python-oriented scritto in Rust, integrato in una toolchain più ampia composta da parser, checker, emitter e CLI. L'obiettivo di prodotto di lungo periodo non è semplicemente "trovare più errori", ma costruire un front-end statico solido, riusabile e estendibile:

- conformance Python alta;
- `0 false positives` sulla suite di riferimento;
- semantica abbastanza matura da riusarsi in futuro anche per LSP e tooling interattivo;
- architettura stabile, senza accumulare patch locali difficili da mantenere.

Alla data attuale la baseline verificata è:

- `Correctly found: 588 / 1200`
- `49.0% recall`
- `Unexpected (false positives): 0`
- `Lenient: 146 / 146`
- `Strict: 55 / 146`

L'obiettivo a lungo termine è arrivare a circa `95% recall`, cioè intorno a `1140 / 1200`, mantenendo il vincolo non negoziabile di `0 false positives`.

Il lavoro fatto fin qui dimostra che il progetto è già oltre la fase prototipale: il checker ha acquisito basi serie su constructors, dataclass, namedtuple, typed dict, callables, class objects, alias/type expressions, forward refs, variadic tuples e `TypeVarTuple`. Il principale limite residuo non è "mancano poche regole", ma "mancano ancora alcuni macro-filoni semantici completi". La strategia corretta è quindi continuare per workstream strutturali, non per micro-fix opportunistici.

## 2. Product Goal

Il checker deve convergere verso un modello Python typing realistico, con queste proprietà:

- alta copertura semantica della typing spec moderna;
- zero regressioni sulle suite esistenti;
- comportamento stabile e spiegabile;
- possibilità di riuso in LSP, hover, completions, go-to-definition e diagnostics incrementali;
- possibilità futura di introdurre stubs bundled o typeshed solo quando la semantica sottostante sarà abbastanza matura da assorbirli.

Questo implica che il recall non deve salire a costo di:

- false positives;
- regressioni su parser/emitter/CLI;
- aumento del debito tecnico nel checker;
- introduzione di special case non riusabili.

## 3. Non-Negotiable Validation Gates

Ogni tranche di sviluppo deve rispettare tutti questi gate.

### Rust unit and integration gates

- `cargo test -p dx-parser` must stay green
- `cargo test -p dx-emit` must stay green
- `cargo test -p dx-cli` must stay green
- `cargo test -p dx-check` must not exceed the accepted historical failures

### Current accepted `dx-check` failures

Lo stato accettato è:

- `111 passed, 6 failed`

I `6` failure residui sono pre-esistenti/accettati e non vanno considerati regressioni:

- `5` generic arity tests
- `1` undefined_variable test

### Build and conformance gates

- `cargo build --release -p dx-cli`
- `DX=target/release/dx-cli python3 scripts/conformance.py /tmp/typing-conformance/conformance/tests/`

Vincolo assoluto:

- `Unexpected (false positives): 0`

## 4. Why The Problem Is Hard

Il progetto implementa una semantica Python moderna, non un sistema di tipi chiuso e minimale. I punti difficili sono:

- alias e type expressions possono esistere sia come tipi sia come runtime objects;
- una classe Python è sia class object sia costruttore callable;
- `TypedDict`, `NamedTuple`, `dataclass`, `Protocol`, `TypeAliasType`, `TypeForm`, `TypeVarTuple`, `ParamSpec`, `Unpack`, `Required`, `ReadOnly`, `InitVar`, `KW_ONLY` introducono semantiche speciali;
- i falsi negativi non dipendono solo da singole regole mancanti, ma spesso dal fatto che troppa informazione collassa in `Unknown`, o viene impoverita prima di arrivare al punto in cui servirebbe;
- typeshed/stubs non possono essere "ingoiati" bene finché il checker non modella abbastanza correttamente constructors, class objects, callable signatures, metatype semantics e type expressions.

## 5. High-Level Architecture

### Key crates

- `crates/dx-parser`
  - parsing del Python superset e delle type annotations
- `crates/dx-ir`
  - rappresentazione UIR/AST e tipi interni
- `crates/dx-check`
  - declaration pass, inferenza, assignability, solver, checker semantico
- `crates/dx-emit`
  - re-emission Python e altre trasformazioni
- `crates/dx-cli`
  - entrypoint per `check` e harness di conformance

### Core checker files

- `crates/dx-check/src/declare.rs`
  - raccolta simboli, metadata di classi, alias, type params, constructors, special forms
- `crates/dx-check/src/infer.rs`
  - inferenza espressioni/statements, checking call-site, diagnostics principali
- `crates/dx-check/src/assignable.rs`
  - compatibilità tra tipi
- `crates/dx-check/src/solver.rs`
  - solving locale per generics e call-site inference
- `crates/dx-check/src/unifier.rs`
  - unificazione
- `crates/dx-check/src/subst.rs`
  - substitution / instantiate / normalize
- `crates/dx-check/src/env.rs`
  - environment e binding metadata
- `crates/dx-check/src/pyi_parser.rs`
  - parser stub locale `.pyi`

### Design principle already adopted

Il checker evita, quando possibile, di irrigidire la subtyping globale (`assignable`) per sbloccare un singolo gruppo di test. La strategia preferita è:

- aggiungere metadata persistente nel declaration pass;
- fare controlli localizzati nei call-site o nelle assegnazioni annotate;
- usare fallback conservativi a `Unknown` nei casi ancora non modellati;
- estendere la semantica solo dopo aver reso riusabile l’infrastruttura.

Questa scelta è stata corretta: ha permesso di salire da una baseline molto bassa fino a `49% recall` mantenendo `0 FP`.

## 6. Current Baseline

### Verified current numbers

- `Correctly found: 588 / 1200`
- `49.0% recall`
- `Missing: 612`
- `Unexpected (false positives): 0`
- `Lenient: 146 / 146`
- `Strict: 55 / 146`

### Interpreting the current state

Il checker non è più "quasi vuoto". Ha già copertura significativa su molte aree semantiche complesse. La parte residua fino al `95%` non è una rifinitura: richiede il completamento di alcuni macro-filoni ancora incompleti.

## 7. Infrastructure Already Built

Questa sezione è il nucleo del documento. Riassume l’infrastruttura già pronta e quindi riusabile dal team.

### 7.1 Constructors And Class Objects

Il checker ha già acquisito una semantica seria per:

- `__init__`
- `__new__`
- metaclass `__call__`
- constructors explicit vs synthesized
- constructor callable paths
- class objects e `type[...]` in contesti guidati

#### Important existing metadata

In `ClassInfo` e nel declaration pass esistono già campi/concetti come:

- `has_explicit_init`
- `explicit_init_params`
- metadata per `__new__`
- metadata per metaclass `__call__`
- supporto constructor-aware per `Self`
- campi ordinati e metadata per costruttori sintetici

#### Why this matters

Questo lavoro è stato prerequisito per:

- dataclass
- namedtuple class syntax
- `type[...]`
- callable compatibility dei class objects
- protocol checks sui class objects

### 7.2 Dataclass Semantics

Il macro-filone dataclass è già molto più maturo del minimo:

- simple dataclass constructors
- kwargs nominati
- `init=False`
- field order validation
- `field()` without annotation diagnostics
- inheritance checks
- mutable default checks
- `ClassVar` vs instance-field override checks
- `KW_ONLY`
- `InitVar`
- `__post_init__`
- `frozen=True`
- `slots=True`
- `__match_args__`

#### Important existing metadata

Nei metadata di classe e membro sono già presenti concetti come:

- dataclass simple ctor eligibility
- `has_default`
- `include_in_init`
- `is_kw_only`
- `is_initvar`
- `dataclass_frozen`
- `dataclass_slots`
- `slots`
- `dataclass_match_args`

#### Status

Il blocco dataclass core è uno dei più maturi del checker. I residui in quest’area sono più vicini a `dataclass_transform` e semantiche avanzate, non più alle basi del costruttore.

### 7.3 NamedTuple

Supporto già esistente:

- class syntax
- functional syntax (`collections.namedtuple`, `typing.NamedTuple`)
- constructor checking
- arity e kwargs
- tuple indexing
- unpacking
- field immutability
- default-order checks
- illegal names / duplicates
- `rename=True`
- type compatibility `NamedTuple -> tuple[...]`

Questo blocco è sostanzialmente chiuso sul core semantics.

### 7.4 TypedDict

Questo è oggi uno dei blocchi più robusti del checker.

#### Supported semantics

- class syntax e functional syntax
- `Required`, `NotRequired`, `ReadOnly`, `Annotated`
- `total`, `closed`, `extra_items`
- readonly extra items
- required/missing/extra key checks
- key assignment and deletion rules
- `clear()`, `popitem()` and method gating when legal
- `TypedDict -> dict` / `Mapping` checks nei casi supportati
- `**kwargs: Unpack[TypedDict]`
- transitive `closed=True`
- distinction between runtime `dict` and structurally valid dict literal

#### Important existing metadata

Nei metadata di tipo/campo esistono già:

- `typeddict_total`
- `typeddict_closed`
- `typeddict_extra_items`
- `typeddict_extra_items_readonly`
- `is_required`
- `is_readonly`

#### Why this matters

Questo modello è già abbastanza ricco da supportare non solo il checker CLI ma anche future features LSP, perché incorpora shape, presence e readonlyness in modo esplicito.

### 7.5 Callables, Protocol `__call__`, ParamSpec, Concatenate

Esiste già un’infrastruttura seria per callable signatures:

- positional-only parameters (`/`) lungo parser, UIR, emitter e checker
- named kwargs matching
- variadic call-site handling
- `Unpack[TypedDict]` in `**kwargs`
- callable structural comparison per `Protocol.__call__`
- supporto minimo a overload nei protocolli
- `Callable[..., R]`
- `Callable[Concatenate[..., P], R]`
- `ParamSpec`
- `P.args` / `P.kwargs`
- `Protocol[P]`

#### Important existing infrastructure

- metadata persistente per callable bindings in `env.rs`
- confronto strutturale di signature, non solo `Type::Fun` impoverito
- separation tra parsing UIR e checking dei parameter kinds

#### Remaining gap

La semantica callable è forte, ma non ancora completa su tutti gli edge case di alias specializzati, overload più profondi e combinazioni tra `ParamSpec`, alias e protocol callable.

### 7.6 Type Alias, TypeAliasType, TypeForm And Type Expressions

Questo è un altro macro-filone già fortemente avanzato.

#### Existing support

- `TypeAlias`
- `type X = ...` (PEP 695 type statements)
- `TypeAliasType(...)`
- alias runtime/type-form distinction
- alias object vs plain alias semantics
- recursive alias detection nei casi semplici e reciproci
- variadic alias awareness
- `TypeForm[...]`
- forward refs string-based parse-ate con il parser vero delle annotazioni
- quoted type expressions
- runtime annotation visibility checks

#### Important existing parser and AST support

- `TypeAnnotKind::StringExpr`
- `ExprKind::Ellipsis`
- parser di type annotation fragment completo per string refs
- supporto a nomi puntati in type position

#### Important checker support

- `type_alias_types`
- `type_alias_defs`
- unfolding locale degli alias nel path annotato
- type expression validation separata dalla ordinary expression inference

#### Why this matters

Questo è il workstream che rende possibile, in futuro, gestire bene:

- stubs `.pyi`
- typeshed
- LSP hover on aliases
- runtime/type-form interactions

### 7.7 Local `.py` / `.pyi` Import Semantics

Il checker non è più completamente cieco sugli import locali.

#### Existing support

- `import mod`
- `from mod import name`
- `from mod import *`
- moduli locali `.py`
- stub locali `.pyi`
- classi stub locali
- costanti e funzioni semplici da stub locali
- attributi di classe semplici
- membri enum `= ...`
- `_value_` e `value` per enum stub
- metadata `@final`

#### Why this matters

Questa è una base importante per:

- future bundled stubs
- futuro typeshed
- LSP symbol navigation

### 7.8 Numeric Tower And Primitive Coverage

Il type system supporta oggi in modo più corretto:

- `bool <: int <: float <: complex`
- `complex` come primitivo reale
- relative promotions e display coerente

### 7.9 Tuple Shapes, Variadic Tuples And TypeVarTuple

Questo blocco è già stato avviato in modo strutturale.

#### Existing support

- `Unpack[...]` preservato nel parser
- `tuple[()]`
- `tuple[T, ...]`
- `TupleShape`
- `TupleMiddle`
- `prefix / variadic middle / suffix`
- `TypeVarTuple` validation
- `Generic[*Shape]` registration corretta
- local repeated-parameter consistency checks
- constructor/call-site infrastructure per varargs annotated with `Unpack`

#### Important current limit

La rappresentazione esiste, ma la compatibilità profonda tra record nominali variadici specializzati è ancora incompleta. Questo è uno dei grandi driver residui per il recall.

## 8. Known Strategic Decision: Why Typeshed Is Not Bundled Yet

Il progetto **non** deve introdurre adesso `typeshed` bundled in modo massivo.

### Why not yet

Per usare bene typeshed servono già maturi:

- class objects
- constructors
- overloads
- type expressions
- callable signatures
- special forms
- import resolution stub-first

Se questi blocchi non sono completi, typeshed tende a:

- aumentare il rumore;
- introdurre mismatch falsi;
- far emergere un gran numero di path semantici non ancora supportati.

### What is already ready instead

Il checker ha già:

- resolver locale `.py` / `.pyi`
- parser stub locale
- supporto a classi/funzioni/costanti semplici da stub

Questo è il precursore corretto di un future `builtins.pyi` / `typing.pyi` bundled.

### Decision

Typeshed o stubs bundled vanno introdotti solo quando:

- i class objects sono first-class in modo più generale;
- le callable signatures sono più uniformi;
- gli alias/type expressions sono ancora più stabili;
- il declaration pass può assorbire `.pyi` con meno fallback a `Unknown`.

## 9. Main Remaining Gaps

Per arrivare al `95%` non servono cento micro-patch. Servono pochi macro-filoni forti.

### 9.1 Recursive Alias Semantics Beyond The Simple Cases

Situazione attuale:

- cicli semplici e reciproci già gestiti;
- parser e AST già pronti per quoted type expressions e `...`;
- manca ancora la compatibilità profonda per container ricorsivi annidati nei casi come:
  - recursive `list`
  - recursive `Mapping`
  - recursive generic aliases

Problema tecnico:

- la subtyping globale non va irrigidita;
- serve unfolding alias-aware locale nei contesti annotati e container-aware checking più ricco.

### 9.2 Variadic Generics On Nominal Records

Situazione attuale:

- `TupleShape` e `TypeVarTuple` esistono;
- `Generic[*Shape]` viene raccolto;
- alcuni repeated-parameter mismatches vengono trovati;
- manca il confronto profondo di record nominali specializzati variadicamente:
  - `Array[*Shape]`
  - confronti tra `Array[Height]`, `Array[Height, Width]`, ecc.

Questo è uno dei maggiori generatori residui di falsi negativi.

### 9.3 Full Alias / Type Expression Object Model

Situazione attuale:

- `TypeAlias`, `TypeAliasType`, `TypeForm`, `type` statement, forward refs già avanzati;
- restano residui su:
  - alias ricorsivi annidati
  - specializzazione variadica degli alias
  - comportamento runtime/type-form più fine in alcuni edge case

### 9.4 Class Objects As First-Class Builtins

È già stata costruita infrastruttura importante:

- dispatch separato per class constructor calls vs ordinary callables;
- supporto contestuale a alcuni builtin class objects;
- lavoro su `type[...]` e protocol class objects.

Manca ancora il passo pienamente first-class per i builtin class objects in tutti i contesti. Questo è prerequisito per usare bene eventuali stubs bundled e parte della typing spec avanzata.

### 9.5 Overloads And Callable Alias Specialization

La semantica overload è molto migliorata, ma non completa:

- overload resolution su kwargs e variadics ha base forte;
- callable alias generic specializations e alcuni casi ParamSpec/Concatenate profondi restano aperti;
- è un workstream ancora ad alto leverage.

### 9.6 Stub Semantics Beyond Local Support Files

Il supporto locale `.pyi` è buono, ma manca ancora:

- resolver stub-first generale;
- supporto più ricco a `.pyi` complessi;
- eventuale introduzione controllata di `builtins.pyi` / `typing.pyi`.

## 10. Roadmap To 95% Recall

La roadmap proposta è ordinata per rapporto tra:

- leverage sul recall;
- coerenza architetturale;
- riusabilità dell’infrastruttura;
- rischio di false positives.

### Phase 1. Finish Recursive Alias Container Semantics

#### Goal

Chiudere il residuo grosso di `aliases_recursive.py` senza toccare `assignable` globale.

#### Work

- introdurre un layer locale di compatibility alias-aware per container annotati:
  - `list`
  - `Mapping`
  - `dict`
  - tuple recursive aliases
- farlo nel path di annotated assignment e return checking, non in `infer_expr` generalizzato
- supportare unfolding bounded con guard contro i cicli
- distinguere recursive alias espandibile vs alias object runtime

#### Why this first

- il parser e la type-expression semantics sono già pronti;
- non richiede rifondare il checker;
- è un blocco relativamente confinato.

### Phase 2. Variadic Nominal Record Specialization

#### Goal

Rendere first-class il confronto tra record nominali specializzati con `TypeVarTuple`.

#### Work

- migliorare la rappresentazione dei `__type_args__` variadici
- definire un confronto locale variadic-aware per record nominali ripetuti nei call-site
- estendere solver/subst/unifier dove necessario, ma senza irrigidire tutta la subtyping globale
- chiudere i casi tipo `Array[*Shape]`, repeated shape parameters, specialization mismatch

#### Expected impact

Questo è uno dei workstream con il payoff più alto ancora aperti.

### Phase 3. Callable Alias And ParamSpec Completion

#### Goal

Completare i residui nei callable generic alias, `ParamSpec`, `Concatenate`, protocol callable e callable annotations.

#### Work

- usare la metadata di callable binding già presente come representation primaria in più contesti
- migliorare specialization/assignment di alias `Callable[...]`
- rafforzare i path di callable-to-callable compatibility
- completare i casi `Callback[...]`, `Callable[Concatenate[..., P], R]`, protocol callable specializzati

### Phase 4. Generalize Class Objects

#### Goal

Passare dal modello contestuale attuale a un modello più first-class dei builtin class objects.

#### Work

- binding primario come `TypeType(...)` per un sottoinsieme controllato di builtin
- constructor semantics separate dal value semantics della classe
- usare la stessa base per:
  - `type[...]`
  - class-object protocols
  - `TypeForm`
  - future stubs

#### Important note

Questa fase va fatta solo quando il team è pronto a sostenerla end-to-end. Non va forzata con micro-patch.

### Phase 5. Stub Loader Maturity

#### Goal

Arrivare a stubs bundled minimi, non ancora a typeshed intero.

#### Order

1. consolidare ancora il resolver `.pyi`
2. introdurre `builtins.pyi` bundled minimale
3. introdurre `typing.pyi` bundled minimale
4. solo dopo valutare una porzione mirata di typeshed

#### Dependency

Questa fase dipende dalle fasi precedenti, soprattutto class objects, callable semantics e type expressions.

### Phase 6. Advanced Typing Corners

#### Goal

Attaccare i workstream con minore incertezza residua:

- overload edges avanzati
- protocol structural subtyping residuo
- advanced dataclass transforms
- variance and generic consistency residuals
- eventuali descriptor/property semantics mancanti

## 11. Recommended Team Organization

Il lavoro si presta bene a un team piccolo ma esperto, con ownership per workstream, non per file.

### Suggested ownership split

#### Track A: Type Expressions And Alias Semantics

Responsabilità:

- `TypeAlias`
- `TypeAliasType`
- `TypeForm`
- forward refs
- recursive aliases
- quoted type expressions

File focus:

- `declare.rs`
- `infer.rs`
- `parser.rs`
- `uir.rs`

#### Track B: Callable And Generics

Responsabilità:

- `Callable`
- `ParamSpec`
- `Concatenate`
- overloads
- protocol callable
- callable alias specialization

File focus:

- `infer.rs`
- `assignable.rs`
- `solver.rs`
- `env.rs`

#### Track C: Nominal Generics And Class Objects

Responsabilità:

- constructors
- class objects
- `type[...]`
- variadic record specialization
- `TypeVarTuple`

File focus:

- `declare.rs`
- `infer.rs`
- `solver.rs`
- `subst.rs`
- `unifier.rs`

#### Track D: Stubs And Imports

Responsabilità:

- local `.pyi`
- import resolution
- future bundled stubs
- resolver architecture

File focus:

- `infer.rs`
- `pyi_parser.rs`
- `declare.rs`
- `main.rs`

## 12. Development Policy

### Do

- preferire refactor locali riusabili a patch ad hoc
- introdurre metadata persistente nel declaration pass quando serve
- usare canary mirati prima della conformance completa
- fare rollback immediato di tranche che:
  - abbassano il recall netto
  - introducono false positives
  - aumentano molto la complessità senza sbloccare casi reali

### Do Not

- irrigidire `assignable` globale per chiudere un solo file
- introdurre bundled stubs prima che il checker sia pronto
- confondere class object semantics con constructor semantics
- lasciare nel repo tranche senza payoff reale solo perché "quasi funzionano"

## 13. Suggested Validation Workflow Per Tranche

Per ogni tranche:

1. identificare 1-3 canary file principali
2. implementare il cambiamento nel perimetro minimo riusabile
3. eseguire i canary diretti con `target/release/dx-cli check <file>`
4. se i canary sono puliti:
   - `cargo test -p dx-parser`
   - `cargo test -p dx-emit`
   - `cargo test -p dx-cli`
   - `cargo test -p dx-check`
   - `cargo build --release -p dx-cli`
   - `DX=target/release/dx-cli python3 scripts/conformance.py /tmp/typing-conformance/conformance/tests/`
5. accettare la tranche solo se:
   - `Unexpected (false positives): 0`
   - `dx-check` non supera i `6` failure storici accettati
   - nessuna regressione sulle altre crate

## 14. Immediate Next Steps

Se un team esterno deve prendere in carico il lavoro oggi, la sequenza consigliata è:

1. chiudere `aliases_recursive.py` con unfolding locale dei container annotati
2. affrontare specializzazioni nominali variadiche (`TypeVarTuple` su record reali)
3. completare callable alias / ParamSpec specialization
4. solo dopo riaprire il fronte class objects più globale
5. solo dopo ancora preparare `builtins.pyi` / `typing.pyi` bundled

Questa è la sequenza con il miglior rapporto tra:

- crescita del recall;
- miglioramento strutturale della codebase;
- rischio di false positives;
- valore di lungo periodo per il prodotto.

## 15. Final Assessment

Il progetto non è più in una fase di "proof of concept". Ha già:

- una base architetturale forte;
- una porzione importante di typing semantics moderna modellata esplicitamente;
- un processo di sviluppo disciplinato che protegge `0 FP`;
- un chiaro percorso verso un checker riusabile anche per LSP.

Il gap verso `95% recall` è ancora grande, ma è credibile. La codebase contiene già molti dei mattoni fondamentali; il lavoro residuo consiste soprattutto nel completare e generalizzare i macro-filoni giusti, non nel reinventare il checker.

La regola chiave per arrivarci è semplice:

- preferire sempre semantica riusabile a scorciatoie locali;
- proteggere `0 false positives`;
- avanzare per workstream strutturali, non per bugfix casuali.
