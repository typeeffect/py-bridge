# Piano Implementazione: Async Decoloring

## Stato attuale

### Cosa c'è
- **Type system**: `EffectRow` con `Empty`, `Extend { label, rest }`, `Var(id)` — rows polimorfiche
- **Checker**: `ambient_effect` per scope, `check_effectdef` registra ops con effect row, `check_fundef` crea fresh effect var per ogni funzione
- **Emitter**: `async def`/`await`/`async for`/`async with` emessi direttamente quando presenti nel sorgente. `perform` → `yield` (in handler body) o `dx_perform()` (fuori handler)
- **Parser**: parsa `async def`, `await`, `async for`, `async with`, `perform`

### Cosa manca
- Il checker non propaga IO transitivamente (effect rows ci sono ma `Perform` non genera constraint reali)
- L'emitter non riceve info dal checker (pipeline: parse → emit, senza check nel mezzo per transpile)
- Nessun meccanismo per inserire `await` automaticamente o marcare funzioni come `async def`
- Nessun `_maybe_await` runtime bridge

### Gap architetturale chiave
`transpile_and_run` fa `parse → emit` senza passare per il checker. L'emitter lavora solo sull'AST (UIR), non ha accesso ai tipi inferiti. Per il decoloring serve che **l'emitter sappia quali funzioni hanno effetto IO e quali chiamate sono a funzioni IO**.

---

## Fasi di implementazione

### Fase 0: Plumbing — Checker → Emitter (3 giorni)

**Obiettivo**: far arrivare le informazioni sui tipi dal checker all'emitter.

#### 0.1: `EffectInfo` — output del checker per l'emitter

Nuovo struct in `dx-check`:

```rust
/// Per-function effect classification, consumed by the emitter.
pub struct EffectInfo {
    /// Functions that have IO effect (must be emitted as `async def`)
    pub async_fns: HashSet<String>,
    /// Call sites where await is needed: (span) → certainty
    pub await_sites: HashMap<Span, AwaitKind>,
}

pub enum AwaitKind {
    /// Effect resolved statically → emit `await`
    Certain,
    /// Effect unresolved (polymorphic) → emit `_maybe_await()`
    MaybeAwait,
}
```

#### 0.2: Passare `EffectInfo` all'emitter

```rust
// PythonEmitter aggiunge campo opzionale
pub struct PythonEmitter {
    // ... existing fields ...
    effect_info: Option<EffectInfo>,
}

impl PythonEmitter {
    pub fn with_effect_info(mut self, info: EffectInfo) -> Self {
        self.effect_info = Some(info);
        self
    }
}
```

#### 0.3: Aggiornare `transpile_and_run` e CLI

```rust
fn transpile_and_run(source: &str) -> (i32, String, String) {
    let tokens = dx_parser::Lexer::new(source, 0).tokenize();
    let module = dx_parser::Parser::new(tokens).parse_module();
    let check_result = dx_check::Checker::new().check_module(&module);
    let emitter = dx_emit::PythonEmitter::new()
        .with_effect_info(check_result.effect_info);
    let output = emitter.emit_module(&module);
    // ...
}
```

**File modificati**: `dx-check/src/lib.rs` (export), `dx-emit/src/python.rs` (campo + costruttore), `dx-cli/tests/integration.rs`, `dx-cli/src/main.rs`

**Test**: tutti i 307 test esistenti passano (EffectInfo è `None` → comportamento invariato)

---

### Fase 1: Inferenza IO transitiva nel checker (3 giorni)

**Obiettivo**: il checker determina quali funzioni hanno effetto IO.

#### 1.1: Marcare `async def` importate come IO

Quando il parser vede `async def f(...)`, il checker registra `f` con effect row che contiene `IO`:

```rust
// In check_fundef:
if fun.is_async {
    // Force effect row to include IO
    let io_effect = EffectRow::Extend {
        label: "IO".to_string(),
        rest: Box::new(EffectRow::Var(self.fresh.fresh_effect_var())),
    };
    let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
    u.unify_effects(&effect, &io_effect, fun.span)?;
}
```

#### 1.2: Propagare IO via chiamate

Quando una funzione chiama un'altra funzione con effetto IO, il suo effect row deve includere IO. Questo **già funziona** con il meccanismo attuale — l'effect row della funzione chiamata si unifica con l'ambient effect della funzione chiamante.

Il pezzo mancante è nella `infer_call`: quando il tipo della funzione chiamata ha un effect row, unificare quell'effect con l'ambient del chiamante:

```rust
// In infer_call, after resolving function type:
if let Type::Fun { effect: callee_effect, .. } = &callee_type {
    if let Some(ambient) = &self.ambient_effect {
        // Propagate callee effects to caller
        let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
        u.unify_effect_subset(callee_effect, ambient, call_span)?;
    }
}
```

#### 1.3: Perform aggiunge IO all'ambient

```rust
// In ExprKind::Perform:
ExprKind::Perform(inner) => {
    let ty = self.infer_expr(inner)?;
    // Extract effect label from perform target
    if let Some(label) = self.extract_perform_label(inner) {
        if let Some(ambient) = &self.ambient_effect {
            let needed = EffectRow::Extend {
                label,
                rest: Box::new(EffectRow::Var(self.fresh.fresh_effect_var())),
            };
            let mut u = Unifier::new(&mut self.subst, &mut self.fresh);
            u.unify_effect_subset(&needed, ambient, expr.span)?;
        }
    }
    Ok(ty)
}
```

#### 1.4: Raccogliere `EffectInfo` dopo l'inferenza

Dopo `check_module`, walk the substitution per risolvere le effect rows di ogni funzione. Se una funzione ha IO nel suo effect row risolto → `async_fns.insert(name)`.

**File modificati**: `dx-check/src/infer.rs`

**Test**: nuovi unit test in `dx-check`:
- `fn test_io_propagation()` — funzione che chiama async è marcata IO
- `fn test_pure_stays_pure()` — funzione senza IO resta pura
- `fn test_hof_io_resolution()` — HOF con parametro IO risolto

---

### Fase 2: Emitter — auto async/await (3 giorni)

**Obiettivo**: l'emitter usa `EffectInfo` per inserire `async def` e `await`.

#### 2.1: Auto `async def`

In `emit_fundef`, se `effect_info.async_fns.contains(name)`:

```rust
fn emit_fundef(&mut self, fun: &FunDef) {
    self.write_indent();
    // Auto-async: either explicit is_async OR detected by checker
    let is_async = fun.is_async || self.effect_info
        .as_ref()
        .map_or(false, |info| info.async_fns.contains(&fun.name));
    if is_async {
        self.write("async ");
    }
    // ... rest unchanged
}
```

#### 2.2: Auto `await` alle chiamate

In `emit_call`, se il call site è in `await_sites`:

```rust
fn emit_call(&mut self, func: &Expr, args: &[Expr], kwargs: &[(String, Expr)]) {
    let await_kind = self.effect_info
        .as_ref()
        .and_then(|info| info.await_sites.get(&func.span));

    match await_kind {
        Some(AwaitKind::Certain) => {
            self.write("(await ");
            self.emit_call_inner(func, args, kwargs);
            self.write(")");
        }
        Some(AwaitKind::MaybeAwait) => {
            self.write("(await _dx_maybe_await(");
            self.emit_call_inner(func, args, kwargs);
            self.write("))");
        }
        None => {
            self.emit_call_inner(func, args, kwargs);
        }
    }
}
```

#### 2.3: Emettere `_dx_maybe_await` nel preamble

Quando `EffectInfo` contiene almeno un `MaybeAwait`, emettere nel preambolo:

```python
import inspect as _inspect

async def _dx_maybe_await(val):
    if _inspect.isawaitable(val):
        return await val
    return val
```

#### 2.4: `perform` fuori handler → `await` IO call

Quando `perform IO.read(url)` è fuori da un handler body, e c'è EffectInfo, emettere come `await` direttamente:

```python
# perform IO.read(url) → await io_read(url)
```

Questo richiede un mapping effect op → funzione Python (configurabile via TOML o hardcoded per IO builtin).

**File modificati**: `dx-emit/src/python.rs`

**Test**:
- `test_auto_async_def` — funzione con IO diventa `async def`
- `test_auto_await` — chiamata a funzione IO ha `await`
- `test_no_await_pure` — funzione pura non ha `await`
- `test_maybe_await_hof` — HOF polimorfa ha `_dx_maybe_await`

---

### Fase 3: Risoluzione effetti al call site per HOF (2 giorni)

**Obiettivo**: distinguere monomorphize da `_maybe_await` per le HOF.

#### 3.1: Call site analysis nel checker

Quando il checker vede `map(f, items)` e `f` è risolto a una funzione con IO effect → il call site di `f(x)` dentro `map` è `AwaitKind::Certain`.

Quando `f` viene da un dict/list e l'effect row è ancora `Var(unresolved)` → `AwaitKind::MaybeAwait`.

```rust
// Nella raccolta di EffectInfo, per ogni call site:
fn classify_call(&self, callee_type: &Type, span: Span) -> Option<AwaitKind> {
    match callee_type {
        Type::Fun { effect, .. } => {
            let resolved = self.subst.apply_effect(effect);
            if self.effect_contains_io(&resolved) {
                Some(AwaitKind::Certain)
            } else if self.effect_is_variable(&resolved) {
                // Unresolved → could be IO, use runtime check
                Some(AwaitKind::MaybeAwait)
            } else {
                // Resolved pure → no await
                None
            }
        }
        Type::Unknown => None, // Gradual: no checking
        _ => None,
    }
}
```

#### 3.2: Monomorphize per HOF con tipo noto

Quando il checker risolve `map(f=fetch)` e `fetch` ha IO, tutta la catena di chiamate dentro `map` viene marcata `Certain`. In pratica non serve generare due versioni — basta che l'emitter sappia al call site se fare `await` o no.

Il "monomorphize" nell'emitted code si manifesta come: la funzione `map` è emessa come `async def` (perché chiama qualcosa di IO), e le chiamate interne hanno `await`. Se in un altro call site `map(f=str.upper)` con `f` pura, `map` è emessa senza async. Ma questo richiede emissione duplicata.

**Alternativa pragmatica**: se una HOF ha *almeno un* call site IO, emetti come `async def` sempre, e usa `_dx_maybe_await` per le chiamate al parametro. Overhead: ~50ns per chiamata al parametro. Niente monomorphize, una sola versione.

```python
# map è usata sia con fetch (IO) che con str.upper (pure)
# → emetti una volta sola, con _dx_maybe_await
async def map_items(f, items):
    return [(await _dx_maybe_await(f(x))) for x in items]
```

Questo semplifica enormemente e il costo è irrilevante. Il monomorphize vero (due versioni) si può aggiungere dopo come ottimizzazione se servisse.

**File modificati**: `dx-check/src/infer.rs` (classify_call)

**Test**:
- `test_hof_io_resolved_certain` — `map(fetch)` → call a `f(x)` è Certain
- `test_hof_pure_no_await` — `map(str.upper)` → nessun await
- `test_hof_mixed_maybe_await` — stessa HOF usata con IO e pure → MaybeAwait

---

### Fase 4: `async def` importate da stubs (2 giorni)

**Obiettivo**: quando dx importa un modulo Python con funzioni async, marcarle come IO.

#### 4.1: Stubs per librerie async

Nuovo file stub: `stubs/asyncio.pyi`, `stubs/aiohttp.pyi`, `stubs/httpx.pyi`

```python
# stubs/aiohttp.pyi
class ClientSession:
    async def get(self, url: str) -> ClientResponse: ...
    async def post(self, url: str, data: bytes) -> ClientResponse: ...

class ClientResponse:
    async def text(self) -> str: ...
    async def json(self) -> dict: ...
```

#### 4.2: Pyi parser riconosce `async def`

Il pyi parser (`crates/dx-check/src/pyi_parser.rs`) deve riconoscere `async def` e registrare la funzione con effect row IO.

#### 4.3: Import resolution

Quando il checker processa `from aiohttp import ClientSession`, carica lo stub e registra i metodi con IO effect.

**File modificati**: `dx-check/src/pyi_parser.rs`, nuovi stubs in `stubs/`

**Test**:
- `test_aiohttp_import_io` — `session.get(url)` ha IO effect
- `test_mixed_import` — modulo con funzioni sync e async

---

### Fase 5: Entry point e asyncio.run (1 giorno)

**Obiettivo**: se il top-level code ha effetto IO, wrappare in `asyncio.run()`.

#### 5.1: Detect top-level IO

Se il modulo ha statement top-level che richiedono IO (call a funzioni async), emettere:

```python
import asyncio

async def _dx_main():
    # ... top level statements ...

asyncio.run(_dx_main())
```

#### 5.2: Regola semplice

Se `EffectInfo.async_fns` include qualsiasi funzione chiamata al top level, o se c'è un `perform` al top level → wrap.

**File modificati**: `dx-emit/src/python.rs` (emit_module)

**Test**:
- `test_top_level_io_wrapped` — top level con IO → `asyncio.run()`
- `test_top_level_pure_no_wrap` — nessun IO → codice diretto

---

### Fase 6: Integration test end-to-end (2 giorni)

**Obiettivo**: test completi che verificano il decoloring su codice reale.

#### Test fixtures da creare

**`fixtures/decolor_basic.dx`** — caso base:
```python
@effect
class IO:
    def read(url: str) -> str: ...

def fetch(url: str) -> str:
    return perform IO.read(url)

def process(url: str) -> str:
    data = fetch(url)
    return data.upper()
```
Verifica: `fetch` e `process` emesse come `async def`, `await` inseriti.

**`fixtures/decolor_hof.dx`** — HOF con tipo noto:
```python
def map_items(f, items):
    return [f(x) for x in items]

result = map_items(fetch, ["a", "b"])
```
Verifica: `map_items` emessa come `async def`, `await` su `f(x)`.

**`fixtures/decolor_dict.dx`** — caso `_maybe_await`:
```python
handlers = {"fetch": fetch, "upper": str.upper}
result = handlers["fetch"]("url")
```
Verifica: `_dx_maybe_await` emesso.

**`fixtures/decolor_nested.dx`** — propagazione profonda:
```python
def a(): return b()
def b(): return c()
def c(): return fetch("url")
```
Verifica: `a`, `b`, `c` tutte `async def`, `await` a ogni livello.

**`fixtures/decolor_gradual.dx`** — codice async esistente + nuovo senza async:
```python
async def old_fetch(url: str) -> str:
    return url  # simula async

def new_process(url: str) -> str:
    data = old_fetch(url)  # chiama async senza await
    return data
```
Verifica: `new_process` emessa come `async def`, `await old_fetch(url)` inserito.

**`fixtures/decolor_pure.dx`** — funzione pura non toccata:
```python
def add(a: int, b: int) -> int:
    return a + b

print(add(1, 2))
```
Verifica: nessun `async`, nessun `await`, nessun `_dx_maybe_await`.

---

## Riepilogo effort

| Fase | Cosa | Giorni | Dipende da |
|------|------|--------|------------|
| **0** | Plumbing checker→emitter | 3 | — |
| **1** | Inferenza IO transitiva | 3 | Fase 0 |
| **2** | Emitter auto async/await | 3 | Fase 0, 1 |
| **3** | HOF: classify call sites | 2 | Fase 1 |
| **4** | Stubs async per librerie | 2 | Fase 1 |
| **5** | Top-level asyncio.run | 1 | Fase 2 |
| **6** | Integration test e2e | 2 | Tutte |
| | **Totale** | **~16 giorni** | |

Fase 0+1+2 sono il core (~9 giorni). Fase 3+4+5 completano il quadro (~5 giorni). Fase 6 verifica tutto (~2 giorni).

---

## Decisione pragmatica: monomorphize vs _maybe_await uniforme

Per v0.1, **non monomorphizzare**. Usare `_dx_maybe_await` per tutte le chiamate a parametri HOF con effetto potenzialmente IO. Motivi:

1. Una sola versione di ogni funzione — codice emesso leggibile
2. Overhead irrilevante (~50ns per check)
3. Implementazione 3x più semplice
4. Il monomorphize può essere aggiunto in v0.2 come ottimizzazione

La regola diventa:
- Chiamata diretta a funzione con IO risolto → `await` (zero overhead)
- Chiamata diretta a funzione pura → niente (zero overhead)
- Chiamata a parametro di funzione (HOF) in contesto potenzialmente IO → `_dx_maybe_await`
- Chiamata a funzione da container (dict, list) → `_dx_maybe_await`

---

## Rischi e mitigazioni

| Rischio | Probabilità | Mitigazione |
|---------|-------------|-------------|
| Effect unification loops/cycles | Media | Occurs check già presente, aggiungere depth limit |
| Troppi falsi-async (funzioni marcate IO che non lo sono) | Bassa | Conservativo va bene — un `async def` superfluo non rompe nulla |
| Interop con librerie che ritornano coroutine-like | Bassa | `inspect.isawaitable` copre tutti i protocolli Python |
| Top-level `asyncio.run` nesting | Media | Detect se già dentro un event loop → errore chiaro |
| Performance del checker su file grandi | Bassa | Effect resolution è O(n) nelle funzioni |

---

## Verifica finale

Dopo tutte le fasi:

1. **307 test esistenti passano** — nessuna regressione (EffectInfo assente → no decoloring)
2. **6+ nuovi integration test** per decoloring (basic, HOF, dict, nested, gradual, pure)
3. **Output Python è eseguibile** — `python3` esegue il codice emesso senza errori
4. **Nessun `async`/`await` nel sorgente dx** per i test decoloring — solo `perform`
5. **Codice async emesso è corretto** — verificabile con `asyncio.run()`
