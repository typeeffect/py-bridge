# dx Async Decoloring — Design Document

## 1. Principio

In dx non esiste `async`/`await` nel sorgente. Il programmatore scrive codice "sincrono", il checker inferisce gli effetti, l'emitter genera `async def` + `await` nel Python target.

---

## 2. Tre categorie di funzioni

```
Pure                → effect row vuota -[]->
IO                  → effect row -[IO]-> , effetto algebrico con perform e handler
Blocking            → effect row -[Blocking]-> , marker effect senza handler
```

### Pure

Funzioni senza side-effect. Default, nessuna annotazione:

```python
def parse(data: str) -> dict:
    return json.loads(data)

def cache_get(key: str) -> str:
    return cache[key]
```

### I/O — effetto algebrico con `perform`

Effetto granulare, punto per punto. `perform` marca dove l'effetto accade. L'emitter sa esattamente dove mettere `await`:

```python
def fetch_and_parse(url: str) -> dict:
    data = perform IO.http_get(url)   # IO qui — emesso come await
    result = parse(data)               # Pure qui — nessun await
    return result
```

Emesso:

```python
async def fetch_and_parse(url: str) -> dict:
    data = await http_get(url)       # await solo qui
    result = parse(data)             # nessun await
    return result
```

`perform` è il prezzo del decoloring preciso. Senza di esso, si perde l'informazione di **dove** è l'effetto.

### Blocking — marker effect nella effect row

`Blocking` è nella effect row come `div` (divergenza) in Koka — tracciato dal type system, propagato automaticamente, **nessun handler obbligatorio**. Non è un effetto algebrico (non ha `perform`), è un marker che il compilatore usa per decidere la strategia di emissione.

Precedente: Koka ha `div` nella effect row senza handler. Serve per tracking, non per interazione. Nessuno lo considera un abuso del sistema.

```
parse      : (Data) -[]-> Data                # Pure
fetch      : (Data) -[IO]-> Data              # IO, handler obbligatorio
matrix_mul : (Data) -[Blocking]-> Data        # Blocking, nessun handler
```

Tre tipi distinti nella effect row. Il type system li distingue nativamente.

---

## 3. `Blocking` — fonti e propagazione

### Fonte 1 — Librerie esterne dichiarate in `dx.toml`

```toml
[blocking]
# Moduli interi — tutte le funzioni sono Blocking
modules = ["numpy", "scipy", "torch", "cv2", "sklearn"]

# Funzioni specifiche
functions = [
    "PIL.Image.open",
    "hashlib.pbkdf2_hmac",
    "cryptography.fernet.Fernet.encrypt",
]
```

### Fonte 2 — Propagazione automatica dal checker

```python
# numpy.dot è Blocking da dx.toml
def matrix_mul(a, b):
    return numpy.dot(a, b)      # chiama Blocking → matrix_mul è Blocking

def pipeline(data):
    x = matrix_mul(a, b)        # chiama Blocking → pipeline è Blocking
    return x
```

Il programmatore non annota niente. Il checker propaga `Blocking` dalla foglia (libreria esterna) a tutto il call tree, esattamente come propaga IO da `perform`.

### Fonte 3 — Annotazione manuale (caso raro)

Solo per funzioni CPU heavy scritte a mano che non chiamano librerie esterne:

```python
@blocking
def my_hash(data):
    result = 0
    for i in range(10_000_000):
        result = (result * 31 + data[i % len(data)]) % 2**64
    return result
```

Caso marginale — chi scrive CPU heavy a mano in Python senza numpy/scipy/torch è raro.

---

## 4. Tre tipi incompatibili — nessun subtyping

```
Pure ≠ IO ≠ Blocking
```

Nessun subtyping automatico tra i tre. Sono categorie distinte nella effect row. Questo permette ai contenitori di distinguerli nativamente:

```python
# Solo Pure — garantisce: niente blocco, niente IO
transforms: list[(Data) -[]-> Data]
transforms.append(parse)           # ✓ Pure
transforms.append(fetch)           # ✗ type error: IO
transforms.append(matrix_mul)      # ✗ type error: Blocking

# Solo IO — event loop
io_handlers: list[(Data) -[IO]-> Data]
io_handlers.append(fetch)          # ✓ IO
io_handlers.append(parse)          # ✗ type error: Pure
io_handlers.append(matrix_mul)     # ✗ type error: Blocking

# Solo Blocking — CPU heavy
compute_tasks: list[(Data) -[Blocking]-> Data]
compute_tasks.append(matrix_mul)   # ✓ Blocking
compute_tasks.append(parse)        # ✗ type error: Pure
compute_tasks.append(fetch)        # ✗ type error: IO
```

Nessuna regola speciale — è il type system standard che enforcea.

---

## 5. Promozione esplicita — `promote` e `promote_cpu`

Per mischiare categorie diverse, servono promozioni esplicite. Entrambe producono tipo IO:

```python
promote(f)       # Pure → IO (async def wrapper, event loop)
promote_cpu(f)   # Blocking → IO (run_in_executor wrapper, executor)
```

Il checker verifica che ogni promozione sia usata sulla categoria giusta:

```python
promote(parse)           # ✓ Pure → IO
promote(matrix_mul)      # ✗ errore: Blocking, usa promote_cpu()
promote_cpu(matrix_mul)  # ✓ Blocking → IO
promote_cpu(parse)       # ✗ errore: Pure, usa promote()
```

### If misti

```python
f = fetch if online else parse             # ✗ IO + Pure
f = fetch if online else promote(parse)    # ✓ IO + IO

f = fetch if online else matrix_mul                # ✗ IO + Blocking
f = fetch if online else promote_cpu(matrix_mul)   # ✓ IO + IO
```

### Contenitori misti

```python
handlers: list[(Data) -[IO]-> Data] = [
    fetch,                          # ✓ già IO
    promote(validate),              # ✓ Pure → IO
    promote_cpu(matrix_mul),        # ✓ Blocking → IO via executor
]
```

### Il codice parla

```python
handlers = [
    fetch,                          # IO — fa network
    promote(validate),              # era pura, va bene in event loop
    promote_cpu(train_step),        # era pesante, va in executor
]
```

Chi legge sa immediatamente cosa era originariamente, come viene eseguito, e che qualcuno ci ha pensato.

---

## 6. Promozione compile-time vs runtime

### Compile-time — funzione nota staticamente

Quando il compilatore vede direttamente quale funzione viene promossa:

```python
# dx source
handlers = [fetch, promote(validate), promote_cpu(matrix_mul)]

# emesso
async def _promoted_validate(*args, **kwargs):
    return validate(*args, **kwargs)

async def _promoted_matrix_mul(*args, **kwargs):
    return await loop.run_in_executor(None, matrix_mul, *args)

handlers = [fetch, _promoted_validate, _promoted_matrix_mul]
```

### Runtime — funzione nota solo come variabile

Quando la funzione da promuovere è una variabile (loop, parametro):

```python
# dx source
handlers: list[(Data) -[IO]-> Data] = []
for func in pure_functions:
    handlers.append(promote(func))

# emesso
def _dx_promote_to_async(f):
    async def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return wrapper

handlers = []
for func in pure_functions:
    handlers.append(_dx_promote_to_async(func))
```

Il wrapper runtime è **deterministico** — non è un check "forse await, forse no". Produce sempre una vera `async def`. Structured concurrency funziona:

```python
with taskgroup() as tg:
    for h in handlers:      # tutte async def (native o wrapped)
        tg.spawn(h, data)   # ✓ sempre un vero coroutine
```

### Differenza con `_maybe_await`

| | `promote` / `promote_cpu` | `_maybe_await` |
|---|---|---|
| Quando | Una volta, al punto di promozione | Ad ogni chiamata |
| Cosa decide | Niente — tipo noto, sempre async | Check runtime `hasattr(__await__)` |
| Risultato | Vera `async def` | Dipende dal valore |
| Structured concurrency | ✓ piena | ✗ impossibile |

---

## 7. Monomorphize per HOF polimorfiche

Le HOF con effetto polimorfico `[e]` vengono monomorphizzate — il compilatore emette le versioni effettivamente usate:

```python
# dx source
def transform(f, data):
    return [f(x) for x in data]

transform(fetch, urls)    # e = IO → versione async
transform(parse, items)   # e = Pure → versione sync
```

```python
# emesso — solo le versioni usate
def transform(f, data):
    return [f(x) for x in data]

async def transform_io(f, data):
    return [await f(x) for x in data]
```

Il bloat è minimo — poche HOF (~5-10) usate con entrambi gli effetti. Il compilatore vede tutti i call site e genera solo il necessario.

---

## 8. Structured Concurrency

`spawn` richiede effetto concreto. Funzioni con effetto Unknown non possono usare structured concurrency:

| Categoria | `spawn` (structured) | `await` sequenziale | `fire` (fire-and-forget) |
|-----------|---------------------|-------------------|--------------------------|
| Pure `-[]->` | ✗ (promuovi prima) | ✓ | ✓ |
| Blocking `-[Blocking]->` | ✗ (promuovi prima) | ✓ | ✓ |
| IO `-[IO]->` | ✓ | ✓ | ✓ |
| Promossa (IO) | ✓ | ✓ | ✓ |
| Variabile `[e]` | ✓ (risolto al call site) | ✓ | ✓ |
| Unknown | ✗ errore | ✓ (`_maybe_await`) | ✓ (`_maybe_await`) |

---

## 9. `_maybe_await` — solo interop

`_maybe_await` è il fallback **solo** per codice con effetto Unknown (interop Python non tipizzato):

```python
async def _dx_maybe_await(val):
    if hasattr(val, '__await__'):
        return await val
    return val
```

Casi Unknown:
- `getattr(module, name)` — reflection
- `importlib.import_module(...)` — import dinamico
- Callback da libreria Python senza type stubs

In pratica un progetto dx nativo ha **zero** `_maybe_await` nel codice generato.

---

## 10. `Blocking` — strategia di emissione

Il marker `Blocking` dice **cosa** (CPU heavy), non **come**. Quando promosso a IO via `promote_cpu`, l'emitter sceglie la strategia giusta per il target:

| Target | Strategia |
|--------|-----------|
| CPython (GIL) | `run_in_executor(ProcessPoolExecutor())` |
| Free-threaded Python 3.13+ | `run_in_executor(ThreadPoolExecutor())` |
| JS | `Worker` / `worker_threads` |
| Altro target | Decisione dell'emitter |

Configurabile in `dx.toml`:

```toml
[backend]
blocking_strategy = "process"    # "process" o "thread"
```

Fuori da promozione, `Blocking` non ha effetto runtime — la funzione esegue normalmente. Il wrapper viene generato solo da `promote_cpu()`.

---

## 11. Librerie esterne — `dx.toml`

```toml
[blocking]
# Moduli interi
modules = ["numpy", "scipy", "torch", "cv2", "sklearn"]

# Funzioni specifiche
functions = [
    "PIL.Image.open",
    "hashlib.pbkdf2_hmac",
    "cryptography.fernet.Fernet.encrypt",
]
```

Il programmatore configura `dx.toml` una volta. Da lì:

1. `numpy.dot` ha `Blocking` nella effect row (da dx.toml)
2. `matrix_mul` che chiama `numpy.dot` ha `Blocking` (propagato)
3. `pipeline` che chiama `matrix_mul` ha `Blocking` (propagato)
4. Per mettere `pipeline` in un contenitore IO → serve `promote_cpu(pipeline)`

Zero annotazioni nel codice sorgente per il caso comune.

---

## 12. Risoluzione al call site

Il checker risolve l'effetto polimorfico al call site:

```python
def apply(f, x):
    return f(x)
# tipo: (a -[e]-> b, a) -[e]-> b

apply(fetch, url)         # e = IO → emette await
apply(parse, data)        # e = Pure → emette call diretto
apply(matrix_mul, data)   # e = Blocking → emette call diretto
```

Lambda inline sono sempre risolvibili:

```python
urls.map(\x: perform IO.read(x))    # lambda ha IO → map emesso async
urls.map(\x: x.upper())             # lambda ha Pure → map emesso sync
```

---

## 13. Effetto `Progress` — indipendente

Progress è un effetto algebrico separato, utile per qualsiasi operazione long-running (IO o Blocking):

```python
effect Progress
    update(current: int, total: int) of None
    message(msg: str) of None

@blocking
def train(model, data):
    for epoch in range(1000):
        loss = train_step(model, data)
        perform Progress.update(epoch, 1000)

def download_all(urls):
    for i, url in enumerate(urls):
        perform IO.http_get(url)
        perform Progress.update(i, len(urls))
```

Handler intercambiabili:

```python
with ProgressBar():              # stampa barra
with ProgressLog():              # logga
with ProgressCallback(ui):       # aggiorna UI
with ProgressSilent():           # ignora
```

---

## 14. Perché `Blocking` è nella effect row

`Blocking` non è un effetto algebrico (nessun `perform`, nessun handler obbligatorio). È un **marker effect** nella effect row — tracciato dal type system, senza handler.

Precedente: **Koka** ha `div` (divergenza) nella effect row. Non ha handler — serve per tracking. È prassi consolidata nei sistemi a effetti.

Vantaggi di averlo nella effect row:
- **Contenitori tipizzati** — `list[(Data) -[Blocking]-> Data]` enforceato dal type system
- **Propagazione automatica** — si propaga come qualsiasi effetto
- **Nessuna regola speciale** — il type system standard distingue Pure, IO, Blocking
- **Incompatibilità naturale** — mischiare è un type error, non serve un check ad hoc

---

## 15. Riepilogo

```
Effect row:
  -[]->                   Pure, nessun effetto
  -[IO]->                 I/O asincrono, effetto algebrico con perform/handler
  -[Blocking]->           CPU heavy, marker effect senza handler

Fonti di Blocking:
  dx.toml                 marca librerie esterne (numpy, scipy, torch, ...)
  Propagazione            checker inferisce dal call tree
  @blocking               solo per leaf CPU heavy senza librerie esterne (raro)

Tre categorie incompatibili:
  Pure ≠ IO ≠ Blocking    nessun subtyping, type error se mischiati

Promozione esplicita (il codice parla):
  promote(f)              Pure → IO (async wrapper, event loop)
  promote_cpu(f)          Blocking → IO (executor wrapper)
  Il checker verifica     promote su Blocking = errore, promote_cpu su Pure = errore

Promozione compile-time e runtime:
  Funzione nota           wrapper emesso a compile time
  Variabile               wrapper deterministico a runtime (_dx_promote_to_async)

HOF polimorfiche:
  Monomorphize            versioni IO/Pure emesse solo se usate

Structured concurrency:
  spawn                   richiede IO (nativo o promosso)
  Pure/Blocking           promuovi prima con promote/promote_cpu

Interop Python non tipizzato:
  Unknown                 _maybe_await (fallback runtime ~50ns)
  Structured concurrency  non disponibile per Unknown
```

---

## 16. Vantaggi rispetto a Python

| | Python | dx |
|---|---|---|
| Annotazione async | `async def` + `await` ovunque, virale | Zero nel sorgente |
| CPU in async | `run_in_executor` manuale | `promote_cpu()` esplicito, type-checked |
| Contenitori misti | Crash a runtime | Type error a compile time |
| HOF miste | Duplicazione manuale sync/async | Monomorphize automatico |
| Callback | `asyncio.iscoroutinefunction()` manuale | Promozione esplicita, type-checked |
| Librerie CPU heavy | Nessun tracking | dx.toml + propagazione automatica |
| Il codice parla | Silenzio, scopri a runtime | `promote` / `promote_cpu` documentano l'intento |
| Structured concurrency | Richiede `async def` esplicito | Disponibile per IO nativo o promosso |
