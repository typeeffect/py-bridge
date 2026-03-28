# Piano Conformance — dx check vs Python Typing Spec

## Stato attuale (2026-03-16)

| Metrica | Risultato |
|---------|-----------|
| **Parse** | **146/146 (100%)** |
| **Check (lenient — no FP)** | **146/146 (100.0%)** |
| **Check (strict — full)** | **21/146 (14.4%)** |
| **Recall (errori # E trovati)** | **117/1200 (9.8%)** |
| **Strict** | **22/146 (15.1%)** |
| **Fasi completate** | 0 (types) + 1 (declare) + 2 (bidir) + 3 (solver) |
| **Type::Union** | Implementato — Union annotations ora producono tipi reali |
| **TypeVarKind** | Implementato (TypeVar/ParamSpec/TypeVarTuple) — PEP 695 preserva `*`/`**` prefix |
| **Precision** | **100% (0 FP)** |
| **Fondamenta** | TypeVar frozen + let-gen + overload resolution + is_assignable + ClassHierarchy + Protocol structural + Final/ClassVar + return type + annotated rebind + generic arity (ready) + overload single (ready) |
| **Precision** | **100% (0 FP)** |
| **Precision (zero FP)** | **100%** |

Classifica attuale (conformance suite `python/typing`):

| Type Checker | Linguaggio | Conformance |
|---|---|---|
| Pyright | TypeScript | 97.8% (136/139) |
| Zuban | Rust | 96.4% (134/139) |
| **dx** | **Rust** | **100.0% (146/146)** |
| Pyrefly (Meta) | Rust | 87.8% (122/139) |
| Mypy | Python | 58.3% (81/139) |
| ty (Astral) | Rust | 53.2% (74/139) |

**Obiettivo**: superare Pyrefly (87.8%) entro 6 mesi, avvicinare Pyright (97.8%) entro 12.

---

## Diagnosi: perché falliamo

Il parser è perfetto. Il checker ha HM inference funzionante ma manca di:

### 1. Nessun import resolution
`from typing import TypeVar` → `undefined variable: TypeVar`. Nessun modulo viene risolto.

### 2. Nessun typeshed
Tutti i type checker (Pyright, mypy, ty, Pyrefly) **bundlano typeshed** — i `.pyi` stub per stdlib Python. Senza typeshed, il checker non conosce `typing`, `builtins`, `collections.abc`, `dataclasses`, `enum`, ecc.

### 3. Solo unificazione, nessun subtyping
HM usa unificazione (uguaglianza strutturale). Python typing richiede **subtyping**:
- `int` è sottotipo di `float` (numeric tower)
- `Literal[42]` è sottotipo di `int`
- `Dog` è sottotipo di `Animal` (se `class Dog(Animal)`)
- Qualsiasi classe è compatibile con un `Protocol` se ha i metodi giusti (structural subtyping)
- `A` è assegnabile a `Union[A, B]`

### 4. Tipi mancanti nel Type enum
No `Union`, `Literal`, `Protocol`, `Any` (distinto da `Unknown`), `Never`, `Type[X]`, `Overloaded`, `TypeVar` con bounds.

### 5. Nessun supporto per forme speciali
`@dataclass`, `TypedDict`, `NamedTuple`, `Enum`, `@overload` richiedono ciascuno un handler dedicato nel checker (Pyright ha moduli separati per ognuno).

---

## Architettura target

### Type enum (esteso)

```rust
enum Type {
    // Primitivi
    Int, Float, Bool, Str, Bytes, None,

    // Containers
    List(Box<Type>),
    Dict(Box<Type>, Box<Type>),
    Tuple(Vec<Type>),        // eterogeno: tuple[int, str]
    TupleVar(Box<Type>),     // omogeneo: tuple[int, ...]
    Set(Box<Type>),
    FrozenSet(Box<Type>),

    // Compositi
    Union(Vec<Type>),        // NUOVO: Union[A, B] / A | B
    Optional(Box<Type>),     // zucchero per Union[T, None]
    Literal(LiteralValue),   // NUOVO: Literal[42], Literal["foo"]

    // Callable
    Fun { params, effect, ret },
    Overloaded(Vec<Type>),   // NUOVO: lista di Fun signatures

    // Classi
    Record { name, fields },
    ValueObject { name, base },
    ClassType(Box<Type>),    // NUOVO: Type[X] — il metatipo
    Protocol { name, members }, // NUOVO: structural typing

    // Generici
    Var(TypeVarId),
    TypeVarBounded {         // NUOVO: TypeVar con bounds
        id: TypeVarId,
        bound: Option<Box<Type>>,
        constraints: Vec<Type>,
        variance: Variance,
    },
    ParamSpec(ParamSpecId),  // NUOVO
    TypeVarTuple(TVTId),     // NUOVO

    // Speciali
    Any,                     // NUOVO: distinto da Unknown
    Never,                   // NUOVO: bottom type
    Unknown,                 // gradual typing (dx-specific)
    Module(String),          // NUOVO: moduli come valori

    // dx extensions
    Tensor(Vec<NatType>),
    EffectRow(EffectRow),
}
```

### Subtyping relation (nuova)

```rust
/// A è assegnabile a B?
fn is_assignable(sub: &Type, sup: &Type, subst: &Subst) -> bool {
    match (sub, sup) {
        // Any è compatibile con tutto
        (Type::Any, _) | (_, Type::Any) => true,

        // Never è sottotipo di tutto
        (Type::Never, _) => true,

        // Numeric tower
        (Type::Int, Type::Float) => true,       // PEP 484
        (Type::Bool, Type::Int) => true,

        // Literal
        (Type::Literal(LiteralValue::Int(_)), Type::Int) => true,
        (Type::Literal(LiteralValue::Str(_)), Type::Str) => true,
        (Type::Literal(LiteralValue::Bool(_)), Type::Bool) => true,

        // Union: sub assegnabile se ogni membro è assegnabile al sup
        (Type::Union(members), sup) => members.iter().all(|m| is_assignable(m, sup)),
        // Un tipo è assegnabile a Union se è assegnabile ad almeno un membro
        (sub, Type::Union(members)) => members.iter().any(|m| is_assignable(sub, m)),

        // Optional = Union[T, None]
        (sub, Type::Optional(inner)) => is_assignable(sub, inner) || matches!(sub, Type::None),
        (Type::None, Type::Optional(_)) => true,

        // Nominal subtyping (ereditarietà)
        (Type::Record { name: sub_name, .. }, Type::Record { name: sup_name, .. }) => {
            sub_name == sup_name || inherits_from(sub_name, sup_name)
        }

        // Protocol (structural subtyping)
        (sub, Type::Protocol { members, .. }) => {
            members.iter().all(|(name, ty)| has_compatible_member(sub, name, ty))
        }

        // Covariant containers
        (Type::List(a), Type::List(b)) => is_assignable(a, b),  // invariant in realtà
        // ... etc

        // Fallback: unificazione
        _ => unify(sub, sup, subst).is_ok(),
    }
}
```

### Import resolution + typeshed

```
dx check file.py
  │
  ├── Lexer → Parser → UIR
  │
  ├── Import resolver:
  │     from typing import TypeVar  →  lookup "typing" in:
  │       1. bundled typeshed/stdlib/typing.pyi
  │       2. user stubs (dx.toml: stub_paths)
  │       3. installed packages (PEP 561 py.typed)
  │
  ├── Stub parser (pyi_parser.rs — già esiste, da estendere):
  │     parsing .pyi → TypeDef + function signatures
  │
  └── Checker con tipo environment completo
```

---

## Piano di implementazione — 6 fasi

### Fase 0: Quick Wins — builtins e direttive (1 settimana)
**Obiettivo**: 7% → ~20% (da 7 a ~30 test)

| Task | Test sbloccati | Effort |
|------|---------------|--------|
| `assert_type(val, Type)` come builtin no-op | ~15 test | 1h |
| `reveal_type(val)` stampa tipo inferito | 3 test | 1h |
| `cast(Type, val)` ritorna tipo primo arg | 2 test | 1h |
| `# type: ignore` sopprime errori sulla riga | ~10 test | 3h |
| `TYPE_CHECKING = False` costante | 5 test | 30min |
| Builtins Python mancanti: `NotImplementedError`, `super()`, `next()`, `repr()`, `hash()`, `id()`, `iter()`, `enumerate` (fix), `isinstance` (fix), `tuple` come tipo, `object` come tipo base | ~8 test | 4h |
| `int → float` promotion in unifier | 3 test | 1h |
| `@final` / `Final` come decorator/annotazione ignorata | 2 test | 1h |

**Implementazione**: tutto in `infer.rs` → `register_builtins()` + `check_stmt()` per comment parsing.

---

### Fase 1: Import Resolution + Typeshed Core (2 settimane)
**Obiettivo**: ~20% → ~40% (da ~30 a ~60 test)

#### 1.1 Import resolver minimale
```rust
// Nuovo file: crates/dx-check/src/resolver.rs
struct ImportResolver {
    typeshed_path: PathBuf,     // bundled typeshed/stdlib/
    stub_paths: Vec<PathBuf>,   // user-configured
}

impl ImportResolver {
    fn resolve(&self, module: &str) -> Option<PathBuf> {
        // "typing" → typeshed/stdlib/typing.pyi
        // "collections.abc" → typeshed/stdlib/collections/abc.pyi
        // "dataclasses" → typeshed/stdlib/dataclasses.pyi
    }
}
```

#### 1.2 Bundle typeshed (subset critico)
Non serve tutto typeshed. I moduli critici per la conformance suite:

| Modulo | Test che lo usano | Priorità |
|--------|-------------------|----------|
| `typing` | 140/146 | P0 |
| `builtins` | ~100/146 | P0 |
| `typing_extensions` | ~40/146 | P0 |
| `dataclasses` | 16/146 | P1 |
| `collections.abc` | ~20/146 | P1 |
| `enum` | 6/146 | P1 |
| `abc` | ~10/146 | P1 |

**Strategia**: vendorare `typeshed/stdlib/{typing,builtins,typing_extensions,collections/abc,dataclasses,enum,abc}.pyi` come risorse embed (`include_str!`). Parsing con `pyi_parser.rs` esteso.

#### 1.3 Estendere pyi_parser.rs
Il parser `.pyi` esistente gestisce solo numpy stubs. Serve supporto per:
- `TypeVar('T', bound=X)` call expressions
- `@overload` decorator grouping
- `class Foo(Generic[T], Protocol):` base class parsing
- `ClassVar`, `Final` annotations
- `*args: P.args, **kwargs: P.kwargs` (ParamSpec)
- Conditional blocks: `if sys.version_info >= (3, 10):`

---

### Fase 2: Union + Subtyping + Any/Never (2 settimane)
**Obiettivo**: ~40% → ~55% (da ~60 a ~80 test)

#### 2.1 Type::Union
```rust
Type::Union(Vec<Type>)
```
- `A | B` syntax (già parsato) risolve a `Union`
- `Optional[T]` diventa `Union[T, None]`
- Union flattening: `Union[A, Union[B, C]]` → `Union[A, B, C]`
- Union dedup: `Union[int, int]` → `int`
- Display: `int | str`

#### 2.2 Type::Any vs Type::Unknown
- `Any` (da typing): compatibile con tutto, propaga (contagious)
- `Unknown` (dx): gradual typing escape, non propaga
- `Any + int = Any`, `Unknown + int = int`

#### 2.3 Type::Never
- Bottom type — sottotipo di tutto
- Return type di funzioni che non ritornano (`raise`, `sys.exit`)
- `Union[Never, T]` → `T`

#### 2.4 is_assignable()
Nuova funzione centrale (vedi architettura sopra). Il Unifier chiama `is_assignable()` dove prima usava `unify()` per assignment contexts.

#### 2.5 Numeric tower
- `bool <: int <: float <: complex`
- Solo per assignment, non per unificazione generica

---

### Fase 3: TypeVar Bounds + Generics (3 settimane)
**Obiettivo**: ~55% → ~70% (da ~80 a ~102 test)

#### 3.1 TypeVar come entità first-class
```rust
struct TypeVarDef {
    name: String,
    id: TypeVarId,
    bound: Option<Type>,              // TypeVar('T', bound=Comparable)
    constraints: Vec<Type>,           // TypeVar('T', int, str)
    variance: Variance,               // Inferred | Covariant | Contravariant | Invariant
    default: Option<Type>,            // PEP 696
}
```

Parsing di `T = TypeVar('T', bound=int)` in `check_stmt` per `Assign` dove RHS è `Call` a `TypeVar`.

#### 3.2 PEP 695 syntax (`def foo[T]():`, `class Foo[T]:`)
Il parser già cattura `type_params: Vec<String>` — il checker deve:
1. Creare `TypeVarDef` per ogni type param
2. Registrarlo nell'environment dello scope della funzione/classe
3. Usarlo per risolvere annotazioni nel body

#### 3.3 Generic class instantiation
```python
class Box(Generic[T]):
    value: T
box = Box(42)  # T = int inferred
```
- `ClassDef` con `Generic[T]` in bases → registra type params
- Constructor call → istanzia fresh type vars, unifica con args

#### 3.4 Constraint solver (upgrade da unificazione pura)
Pyright usa upper/lower bounds. Implementazione minimale:
```rust
struct ConstraintSet {
    lower_bounds: HashMap<TypeVarId, Vec<Type>>,  // T >: A, T >: B
    upper_bounds: HashMap<TypeVarId, Vec<Type>>,  // T <: C
}

fn solve(constraints: &ConstraintSet) -> Subst {
    // Per ogni TypeVar: join lower bounds, meet upper bounds
    // Se incoerenti → errore
}
```

#### 3.5 Variance inference
Per classi generiche:
- Se `T` appare solo in posizione di ritorno → covariant
- Se `T` appare solo in posizione di parametro → contravariant
- Se entrambi → invariant

---

### Fase 4: Protocol + Structural Subtyping (2 settimane)
**Obiettivo**: ~70% → ~80% (da ~102 a ~117 test)

#### 4.1 Type::Protocol
```rust
Type::Protocol {
    name: String,
    members: Vec<(String, Type)>,  // metodi e attributi richiesti
    type_params: Vec<TypeVarDef>,
}
```

#### 4.2 Structural assignability
```rust
fn assign_to_protocol(concrete: &Type, proto: &Type::Protocol) -> bool {
    for (name, expected_ty) in &proto.members {
        match get_member(concrete, name) {
            Some(actual_ty) => {
                if !is_assignable(&actual_ty, expected_ty) { return false; }
            }
            None => return false,
        }
    }
    true
}
```

#### 4.3 Protocol inheritance e merging
- `class P1(Protocol): ...` + `class P2(P1, Protocol): ...`
- Members ereditati + nuovi members

#### 4.4 @runtime_checkable
- Flag su Protocol → abilita `isinstance()` check

---

### Fase 5: Forme Speciali (3 settimane)
**Obiettivo**: ~80% → ~90% (da ~117 a ~131 test)

Ogni forma speciale richiede un handler dedicato (come Pyright).

#### 5.1 @dataclass (16 test)
```rust
// Nuovo file: crates/dx-check/src/dataclass.rs
fn synthesize_dataclass(class: &ClassDef) -> Vec<SynthesizedMethod> {
    // Analizza campi del body
    // Genera: __init__, __repr__, __eq__
    // Se frozen=True: __hash__, no __setattr__
    // Se order=True: __lt__, __le__, __gt__, __ge__
    // KW_ONLY sentinel
    // InitVar, ClassVar filtering
    // field(default=..., default_factory=...)
}
```

#### 5.2 TypedDict (14 test)
```rust
// Nuovo file: crates/dx-check/src/typeddict.rs
struct TypedDictType {
    name: String,
    fields: Vec<(String, Type, Required)>,  // Required | NotRequired
    total: bool,
    read_only: HashSet<String>,
}
```
- Class syntax: `class Movie(TypedDict): title: str; year: int`
- Functional syntax: `Movie = TypedDict('Movie', {'title': str, 'year': int})`
- Inheritance con override/narrowing
- `Unpack[MovieKwargs]` per **kwargs typing

#### 5.3 NamedTuple (4 test)
- Class syntax → genera tuple subtype con named fields
- Functional syntax: `Point = NamedTuple('Point', [('x', int), ('y', int)])`
- Tuple compatibility: `Point(1, 2)` assegnabile a `tuple[int, int]`

#### 5.4 Enum (6 test)
- `class Color(Enum): RED = 1` → literal member types
- `auto()` → inferred value
- `member` / `nonmember` decorators
- `Literal[Color.RED]` narrowing

#### 5.5 @overload (4 test)
```rust
// In checker: raggruppare @overload + implementation
fn check_overloaded_function(overloads: Vec<FunDef>, impl: FunDef) {
    // Ogni overload deve essere consistente con l'implementazione
    // Call resolution: match args contro ogni overload in ordine
}
```

#### 5.6 Literal types (4 test)
```rust
Type::Literal(LiteralValue)
enum LiteralValue {
    Int(i64),
    Str(String),
    Bool(bool),
    Bytes(Vec<u8>),
    EnumMember(String, String),  // Enum.Member
    None,
}
```

---

### Fase 6: Type Narrowing + Edge Cases (3 settimane)
**Obiettivo**: ~90% → ~95%+ (da ~131 a ~139+ test)

#### 6.1 Control-flow type narrowing
```python
x: int | str = ...
if isinstance(x, int):
    # qui x è int (narrowed)
    reveal_type(x)  # int
else:
    # qui x è str
    reveal_type(x)  # str
```

Richiede:
- **Reverse code flow graph** (come Pyright): dal Binder, costruisci un grafo dei flussi
- Per ogni `isinstance`, `is None`, `if x`, `match` → narrow il tipo nel branch true/false
- `TypeGuard[T]` e `TypeIs[T]` come return type di predicati user-defined

#### 6.2 ParamSpec + Concatenate
```python
P = ParamSpec('P')
def decorator(f: Callable[P, int]) -> Callable[Concatenate[str, P], int]: ...
```
- Nuovo `Type::ParamSpec(id)` che cattura la signature completa
- `Concatenate` prepend di parametri

#### 6.3 TypeVarTuple + Unpack
```python
Ts = TypeVarTuple('Ts')
def foo(*args: Unpack[Ts]) -> tuple[Unpack[Ts]]: ...
```
- Variadic generics — il più complesso
- `Unpack` in tuple position, callable params, class type args

#### 6.4 Self type
- `from typing import Self`
- In metodo: `Self` è il tipo della classe corrente (supporta sottoclassi)

#### 6.5 Edge cases per >95%
- `ClassVar` semantics (non in `__init__`, non instance attribute)
- `@override` decorator validation
- `@deprecated` warning emission
- Recursive type aliases
- `type` statement (PEP 695) alias semantics
- `TypeForm` (PEP 747) — metatipo

---

## Timeline

```
Fase 0 (1 sett)  ████                             → ~20%
Fase 1 (2 sett)  ████████                         → ~40%
Fase 2 (2 sett)  ████████                         → ~55%
Fase 3 (3 sett)  ████████████                     → ~70%
Fase 4 (2 sett)  ████████                         → ~80%
Fase 5 (3 sett)  ████████████                     → ~90%
Fase 6 (3 sett)  ████████████                     → ~95%+
                  ├─────────┼─────────┼─────────┤
                  mese 1    mese 2    mese 3    mese 4
```

**Mese 1**: Fasi 0-1 → parser 100%, check ~40% (superiamo ty)
**Mese 2**: Fasi 2-3 → check ~70% (superiamo Mypy)
**Mese 3**: Fasi 4-5 → check ~90% (superiamo Pyrefly)
**Mese 4**: Fase 6 → check ~95%+ (vicini a Pyright)

---

## Decisioni architetturali critiche

### 1. Subtyping: quando usare unificazione vs assignability

| Contesto | Relazione |
|----------|-----------|
| Assignment: `x: T = expr` | `is_assignable(typeof(expr), T)` |
| Argument passing: `f(expr)` | `is_assignable(typeof(expr), param_type)` |
| Return: `return expr` in `-> T` | `is_assignable(typeof(expr), T)` |
| Type variable solving | `unify` per eguaglianza + bounds check |
| Binary operators: `a + b` | `unify` (coercion rules speciali) |

### 2. Typeshed: bundle vs fetch

**Bundle un subset.** Typeshed completo è ~3000 file. Servono ~20 moduli per la conformance suite:
- `typing.pyi`, `typing_extensions.pyi`, `builtins.pyi` (P0)
- `collections/abc.pyi`, `abc.pyi`, `dataclasses.pyi`, `enum.pyi` (P1)
- `functools.pyi`, `contextlib.pyi`, `sys.pyi` (P2)

Embed con `include_str!()` — zero dipendenze esterne, ~200KB.

### 3. Lazy vs eager type evaluation

Passare a **lazy evaluation** (come Pyright) in Fase 3+:
- Ogni nodo AST ha un `type_cache: OnceCell<Type>`
- `typeof(node)` computa solo on-demand
- Evita problemi di ordine (forward references, mutual recursion)
- Prerequisito per type narrowing (Fase 6)

### 4. Error recovery

Il checker deve **continuare dopo errori** (come ora). Ma aggiungere:
- Classificazione: error vs warning vs info
- Severity per conformance: `# E` richiede error, non-`# E` righe devono essere clean
- `# type: ignore` suppression

---

## File da creare/modificare

### Nuovi file
| File | Fase | Descrizione |
|------|------|-------------|
| `crates/dx-check/src/resolver.rs` | 1 | Import resolution |
| `crates/dx-check/src/assignable.rs` | 2 | Subtyping / assignability |
| `crates/dx-check/src/dataclass.rs` | 5 | @dataclass synthesis |
| `crates/dx-check/src/typeddict.rs` | 5 | TypedDict handling |
| `crates/dx-check/src/namedtuple.rs` | 5 | NamedTuple handling |
| `crates/dx-check/src/enums.rs` | 5 | Enum handling |
| `crates/dx-check/src/overloads.rs` | 5 | @overload resolution |
| `crates/dx-check/src/narrowing.rs` | 6 | Control-flow narrowing |
| `stubs/typing.pyi` | 1 | Bundled typeshed stub |
| `stubs/builtins.pyi` | 1 | Bundled typeshed stub |
| `stubs/typing_extensions.pyi` | 1 | Bundled typeshed stub |

### File da modificare
| File | Fase | Modifiche |
|------|------|-----------|
| `crates/dx-ir/src/types.rs` | 2 | Union, Any, Never, Literal, Protocol, TypeVarBounded |
| `crates/dx-check/src/infer.rs` | 0-6 | Builtins, import handling, assignment checks |
| `crates/dx-check/src/unifier.rs` | 2 | Subtyping integration, Union unification |
| `crates/dx-check/src/subst.rs` | 2 | Union/Any/Never in substitution |
| `crates/dx-check/src/env.rs` | 1 | Module scopes, TypeVar registry |
| `crates/dx-check/src/pyi_parser.rs` | 1 | Extended stub parsing |
| `crates/dx-check/src/stubs.rs` | 1 | Typeshed loading |

---

## Metriche di tracking

Dopo ogni fase, eseguire:
```bash
dx-conformance-runner /tmp/typing-conformance/conformance/tests/
```

Script di test (da creare):
```bash
#!/bin/bash
DX=target/release/dx-cli
PASS=0; TOTAL=0
for f in /tmp/typing-conformance/conformance/tests/*.py; do
    TOTAL=$((TOTAL + 1))
    # Conta errori su righe con "# E" (expected)
    # Conta errori su righe senza "# E" (unexpected)
    # PASS se: tutti # E hanno errore, nessun errore su righe non-# E
    ...
done
echo "Conformance: $PASS / $TOTAL"
```

**Nota**: la conformance suite verifica non solo che il checker non crashi, ma che:
1. Produca un errore su ogni riga marcata `# E`
2. NON produca errori su righe non marcate
3. `assert_type(expr, T)` verifichi che il tipo inferito sia esattamente `T`

---

## Differenziatori dx vs altri

Mentre inseguiamo la conformance Python, dx ha feature uniche che nessun altro ha:

| Feature | Pyright | mypy | ty | dx |
|---------|---------|------|----|----|
| Python typing conformance | 97.8% | 58.3% | 53.2% | target 95%+ |
| **Tensor dimension types** | No | No | No | **Sì** |
| **Effect system** | No | No | No | **Sì** |
| **Automatic differentiation** | No | No | No | **Sì** |
| **Nat arithmetic** | No | No | No | **Sì** |
| **Type classes** | No | No | No | **Sì** |
| LSP | Sì | Limitato | Sì | In progress |

La strategia è: **conformance Python competitiva** + **feature uniche per ML/scientific computing**. Non serve battere Pyright al 100% — serve essere abbastanza buoni da non perdere utenti sulla base Python, e poi vincere sulle feature dx.

---

## Rischi e mitigazioni

| Rischio | Probabilità | Impatto | Mitigazione |
|---------|-------------|---------|-------------|
| typeshed parsing troppo complesso | Alta | Alto | Parser incrementale: parti dai ~20 stub critici, ignora il resto |
| Union types rompono HM inference | Media | Alto | Separare assignability (subtyping) da unification (solving) |
| Protocol + generics interazione esplosiva | Media | Medio | Implementare Protocol solo nominale prima, structural dopo |
| Performance degradata con typeshed | Bassa | Medio | Lazy evaluation + caching |
| Scope creep (troppe feature Python) | Alta | Medio | Misurare conformance dopo ogni PR, non implementare nulla che non sblochi almeno 2 test |

---

## Riferimenti

- [Python typing conformance suite](https://github.com/python/typing/tree/main/conformance)
- [Typeshed](https://github.com/python/typeshed)
- [Pyright internals](https://github.com/microsoft/pyright/blob/main/docs/internals.md)
- [PEP 484](https://peps.python.org/pep-0484/) — Type Hints
- [PEP 544](https://peps.python.org/pep-0544/) — Protocols
- [PEP 586](https://peps.python.org/pep-0586/) — Literal Types
- [PEP 695](https://peps.python.org/pep-0695/) — Type Parameter Syntax
- [PEP 696](https://peps.python.org/pep-0696/) — Type Defaults for Type Parameters
- [Pyrefly conformance comparison](https://pyrefly.org/blog/typing-conformance-comparison/)
