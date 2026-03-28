# dx Structured Concurrency, Error Handling, Streaming & Cancellation

## Design Specification

---

## Foundation: Effects as Unifying Substrate

All four features share a single foundation: dx's algebraic effect system. The key insight: structured concurrency, error handling, streaming, and cancellation are four **effect patterns** that compose via the existing handler stack.

The compiler's "async decoloring" extends naturally: just as `perform IO.read(path)` looks synchronous but may be async, `spawn(task)` looks synchronous but may be concurrent.

**No new keywords.** All constructs use existing `with`, `for`, `yield`, `perform` syntax.

---

## 1. Error Handling

### Syntax

```python
# Effect declaration
@effect
class Fail:
    def fail(msg: str) -> Never: ...

# Typed error channels
@effect
class HttpError:
    def http_fail(status: int, body: str) -> Never: ...

# Performing errors (looks like a regular call)
def load_config(path: str) -> dict:
    if not exists(path):
        perform Fail.fail(f"config not found: {path}")
    return parse(perform IO.read(path))

# Handling — context manager pattern
with FailHandler():
    config = load_config("app.toml")

# Handler with default value
@handler(Fail)
class FailToDefault:
    def __init__(self, default):
        self.default = default
    def fail(self, msg: str):
        print(f"Warning: {msg}")
        return self.default

with FailToDefault(default={}):
    config = load_config("missing.toml")  # returns {} on failure
```

### Type System

Error effects use `never` multiplicity (handler never calls `resume`):

```
load_config : (str) -[IO, Fail | e]-> dict
safe_parse  : (str) -[Fail | e]-> int
pure_fn     : (int) -[]-> int           # no effects
```

`int | Fail` in return position is sugar for a function whose effect row includes `Fail`.

### Transpilation

Never-multiplicity effects transpile to Python exceptions:

```python
# dx source
def load_config(path):
    if not exists(path):
        perform Fail.fail(f"not found: {path}")
    return parse(perform IO.read(path))

# Generated Python
def load_config(path):
    if not exists(path):
        raise _DxFailError(f"not found: {path}")
    return parse(_io_read(path))
```

### Python Interop

```python
# Bridge Python exceptions to effects
with CatchAsEffect(ValueError, KeyError):
    data = json.loads(raw)  # exceptions become Fail.fail(str(e))

# Bridge effects to Python exceptions
@handler(Fail)
class PythonExceptionBridge:
    def fail(self, msg: str):
        raise ValueError(msg)
```

---

## 2. Structured Concurrency

### Syntax

```python
# User writes normal-looking code — no async/await
def fetch_all(urls: list[str]) -> list[str]:
    with taskgroup() as tg:
        tasks = [tg.spawn(fetch, url) for url in urls]
    return [t.result for t in tasks]

def fetch(url: str) -> str:
    return perform IO.http_get(url)  # looks sync

# Nursery pattern (stricter)
with nursery() as n:
    n.start(fetch, "http://a.com")
    n.start(fetch, "http://b.com")
    # block waits for ALL children
```

### Semantics

- `taskgroup()` — all spawned tasks must complete or all are cancelled
- `spawn(f, args)` — launch concurrent task within current scope
- No "fire and forget" — every task has an owner
- If any task fails, siblings are cancelled, error propagates

### Type System

```
fetch_all : (list[str]) -[Async, IO | e]-> list[str]
fetch     : (str) -[IO | e]-> str
```

Functions with `Async` in their effect row are automatically emitted as `async def`.

### Transpilation

```python
# dx source
with taskgroup() as tg:
    t1 = tg.spawn(fetch, url1)
    t2 = tg.spawn(fetch, url2)

# Generated Python 3.11+ (asyncio)
async with asyncio.TaskGroup() as _tg:
    _t1 = _tg.create_task(fetch(url1))
    _t2 = _tg.create_task(fetch(url2))

# Generated Python (trio)
async with trio.open_nursery() as _nursery:
    _nursery.start_soon(fetch, url1)
    _nursery.start_soon(fetch, url2)
```

Backend configurable via `dx.toml`:
```toml
[backend]
async_runtime = "asyncio"  # or "trio" or "anyio"
```

### Race — first to complete wins

`race` launches multiple tasks and returns the result of the **first** to complete. All losers are cancelled. This is the fundamental "competitive concurrency" primitive.

```python
# Basic race — first response wins
def fetch_fastest(urls: list[str]) -> str:
    return race([fetch(url) for url in urls])

# Race with timeout — first OR timeout
def fetch_with_fallback(url: str, fallback: str) -> str:
    return race(
        fetch(url),
        delay(5.0, fallback),  # returns fallback after 5s
    )

# Race with explicit tasks
def search(query: str) -> Result:
    with taskgroup() as tg:
        return race(
            tg.spawn(search_db, query),
            tg.spawn(search_cache, query),
            tg.spawn(search_index, query),
        )
        # first result returned, others cancelled
```

#### Semantics

- `race(*tasks)` → returns the value of the first task to complete
- All other tasks are **cancelled** immediately (structured cancellation)
- If the first task to complete **fails**, the error propagates (others still cancelled)
- If ALL tasks fail, a `RaceError` (containing all errors) propagates

#### Race vs taskgroup

| | `taskgroup` | `race` |
|---|---|---|
| Waits for | **all** tasks | **first** task |
| On first complete | continues waiting | **returns, cancels rest** |
| On first failure | cancels siblings, propagates | cancels siblings, propagates |
| Use case | parallel work | competitive alternatives |

#### Variants

```python
# race_ok — first SUCCESS wins (failures don't count)
def fetch_resilient(urls: list[str]) -> str:
    return race_ok([fetch(url) for url in urls])
    # tries all, returns first success
    # only fails if ALL fail

# race_iter — yield results as they complete (ordered by completion)
for result in race_iter([fetch(url) for url in urls]):
    if is_good(result):
        break  # cancels remaining
    # otherwise try next fastest
```

#### Type system

```
race    : (list[Task[a]]) -[Async, Cancel | e]-> a
race_ok : (list[Task[a]]) -[Async, Cancel, Fail | e]-> a
```

`race` performs both `Async` (concurrency) and `Cancel` (cancels losers) effects.

#### Transpilation

```python
# dx source
result = race(fetch(url1), fetch(url2), fetch(url3))

# Generated Python (asyncio)
async def _race(*coros):
    done, pending = await asyncio.wait(
        [asyncio.create_task(c) for c in coros],
        return_when=asyncio.FIRST_COMPLETED,
    )
    for p in pending:
        p.cancel()
    return done.pop().result()

result = await _race(fetch(url1), fetch(url2), fetch(url3))

# Generated Python (trio/anyio)
async with anyio.create_task_group() as tg:
    results = []
    async def _racer(coro):
        results.append(await coro)
        tg.cancel_scope.cancel()
    tg.start_soon(_racer, fetch(url1))
    tg.start_soon(_racer, fetch(url2))
    tg.start_soon(_racer, fetch(url3))
result = results[0]
```

#### Real-world patterns

```python
# Hedged request — send duplicate, take fastest
def hedged_fetch(url: str) -> Response:
    return race(
        fetch(url),                    # primary
        delayed(0.1, fetch(url)),      # hedge after 100ms
    )

# Timeout as race
def with_timeout(seconds: float, fn, *args):
    return race(
        fn(*args),
        delay(seconds, perform Fail.fail("timeout")),
    )

# Service fallback chain
def get_price(item: str) -> float:
    return race_ok(
        fetch_from_primary(item),
        fetch_from_secondary(item),
        fetch_from_cache(item),
    )
```

---

## 3. Streaming

### Syntax

```python
# Stream producer — uses yield (standard Python)
def count_up(start: int = 0) -> Stream[int]:
    n = start
    while True:
        yield n
        n += 1

# Stream consumer — for loop
for x in take(10, count_up()):
    print(x)

# Effectful stream (performs IO)
def fetch_pages(urls: list[str]) -> Stream[str]:
    for url in urls:
        body = perform IO.http_get(url)
        yield body

# Consumption
with HttpHandler():
    for page in fetch_pages(my_urls):
        process(page)
```

### Stream Combinators (standard library)

```python
from dx.streams import map, filter, take, zip, merge, batch, throttle

# Composition
results = map(parse_json, filter(is_valid, fetch_pages(urls)))

# Parallel merge from multiple sources
with taskgroup():
    for item in merge(stream_a, stream_b, stream_c):
        process(item)

# Batching
for chunk in batch(10, data_stream):
    process_batch(chunk)

# Rate limiting
for item in throttle(0.1, fast_stream):  # max 10/sec
    process(item)
```

### Type System

`Stream[T]` is an alias for `Generator[T, None, None]`:

```
count_up    : () -[]-> Stream[int]                  # pure stream
fetch_pages : (list[str]) -[IO | e]-> Stream[str]   # effectful stream
```

### Transpilation

Pure streams = plain Python generators (zero overhead):
```python
# Identical to dx source
def count_up(start=0):
    n = start
    while True:
        yield n
        n += 1
```

Effectful streams = async generators:
```python
# dx source
def fetch_pages(urls):
    for url in urls:
        body = perform IO.http_get(url)
        yield body

# Generated Python
async def fetch_pages(urls):
    for url in urls:
        body = await _io_http_get(url)
        yield body
```

Consumer: `for` → `async for` when stream is effectful.

### Backpressure

Inherent in Python's generator protocol. Generator suspends at each `yield` until consumer calls `__next__()`. Async generators: `async for` provides same backpressure via `__anext__()`.

---

## 4. Cancellation

### Syntax

```python
# Timeout scope
with timeout(5.0):
    result = perform IO.http_get(slow_url)
    # if >5 seconds, Cancelled propagates

# Explicit cancel scope
with cancel_scope() as scope:
    for item in long_stream:
        process(item)
        if done_enough(item):
            scope.cancel()  # breaks out cleanly

# Shield — protect critical section
with shield():
    perform IO.write(path, critical_data)
    # completes even if parent is cancelled

# Checkpoint — explicit cancellation check
def long_computation(data):
    for i in range(len(data)):
        process(data[i])
        if i % 100 == 0:
            checkpoint()  # check if cancelled
```

### Type System

```
long_computation : (list[any]) -[Cancel | e]-> None
```

Functions without `Cancel` in their row are guaranteed non-cancellable.

### Transpilation

```python
# dx: with timeout(5.0):
# asyncio:
async with asyncio.timeout(5.0):
    result = await _io_http_get(slow_url)

# trio:
with trio.fail_after(5.0):
    result = await _io_http_get(slow_url)
```

`checkpoint()` → `await asyncio.sleep(0)` (asyncio) or `await trio.sleep(0)` (trio).

### Cancellation Propagation

Flows **downward** through structured concurrency:
```python
with timeout(10.0):
    with taskgroup() as tg:
        tg.spawn(slow_a)  # cancelled if timeout fires
        tg.spawn(slow_b)  # cancelled if timeout fires
```

Does **NOT** flow upward:
```python
with taskgroup() as tg:
    with timeout(1.0):
        tg.spawn(fast)     # timeout only here
    tg.spawn(another)      # not affected
```

---

## 5. Feature Interactions

### Concurrency + Errors

```python
with FailToDefault(default="partial"):
    with taskgroup() as tg:
        t1 = tg.spawn(fetch, url1)  # succeeds
        t2 = tg.spawn(fetch, url2)  # fails
        # t1 cancelled, Fail propagates to FailToDefault
        # result: "partial"
```

### Streaming + Cancellation

```python
with timeout(5.0):
    for page in fetch_pages(huge_url_list):
        process(page)
        # if total time > 5s, iteration stops cleanly
```

### Errors + Streaming

```python
def fetch_pages(urls):
    for url in urls:
        body = perform IO.http_get(url)
        if "error" in body:
            perform Fail.fail(f"bad response from {url}")
        yield body

with FailHandler():
    for page in fetch_pages(urls):
        process(page)  # Fail terminates stream, handler catches
```

### Race + Errors

```python
# race_ok composes with error handling — first success wins
with FailToDefault(default="unavailable"):
    result = race_ok(
        fetch(primary_url),     # may fail
        fetch(secondary_url),   # may fail
        fetch(cache_url),       # may fail
    )
    # returns first success, or "unavailable" if all fail
```

### Race + Streaming

```python
# Race multiple streams — take the fastest producer
def fastest_feed(sources: list[str]) -> Stream[Event]:
    return race(
        event_stream(s) for s in sources
    )
    # first stream to yield wins, others cancelled
```

### Race + Cancellation

```python
# Hedged request with timeout
with timeout(10.0):
    result = race(
        fetch(url),                    # primary
        delayed(0.05, fetch(url)),     # hedge after 50ms
    )
    # timeout cancels both if neither completes in 10s
    # race cancels loser when winner completes
```

### All Five Together

```python
def fetch_concurrent(urls: list[str]) -> Stream[str]:
    with taskgroup() as tg:
        queue = channel()
        for url in urls:
            tg.spawn(lambda u: queue.send(perform IO.http_get(u)), url)
        for _ in urls:
            yield queue.recv()

with FailToDefault(default=""):
    with timeout(30.0):
        for page in fetch_concurrent(url_list):
            result = process(page)
            if result is None:
                perform Fail.fail("processing failed")
```

---

## 6. Migration from Python Async

### Phase 1: Existing async code works unchanged
```python
async def fetch(url):
    async with aiohttp.ClientSession() as session:
        response = await session.get(url)
        return await response.text()
```

### Phase 2: Gradual migration
```python
def fetch(url):
    return perform IO.http_get(url)  # no async/await
```

### Phase 3: Full dx idiom
```python
def pipeline(config_path, api_url):
    config = load_config(config_path)
    data = fetch_data(api_url)
    return process(config, data)

with HttpHandler(), FileHandler(), taskgroup():
    result = pipeline("config.toml", "http://api.example.com")
```

---

## 7. Implementation Strategy

### Phase 1: Error Handling
- Add `Fail` built-in effect to EffectEnv
- Optimize never-multiplicity to `raise` in emitter
- Python exception bridge

### Phase 2: Streaming
- Add `Stream[T]` type alias
- Handle dual yield/perform in async generators
- Stream combinator library

### Phase 3: Cancellation
- Add `Cancel` built-in effect
- Emit `asyncio.timeout()` / `trio.fail_after()`
- Shield and checkpoint

### Phase 4: Structured Concurrency
- Add `Async` built-in effect
- Taskgroup handler with spawn/await
- Decoloring: auto-detect async from effect analysis
- Backend-configurable runtime

### Compiler Changes Required

| Component | Change |
|---|---|
| **Parser** | None — uses existing `with`, `for`, `yield`, `perform` |
| **Type checker** | Built-in effects (Async, Fail, Cancel) in EffectEnv, Stream[T] alias |
| **Emitter** | Concurrency-aware handler emission, async def from effect rows |
| **Runtime** | Small Python library: handlers, stream combinators |

### Design Decisions

| Decision | Choice | Rationale |
|---|---|---|
| New keywords | None | Minimize breaking changes |
| Concurrency | Handler `with taskgroup():` | Pythonic, uses existing `with` |
| Errors | Never-multiplicity effects | Proven in dx-03/Leibniz |
| Streaming | `yield` + effect tracking | Python generators ARE streams |
| Cancellation | `timeout()`/`cancel_scope()` | Maps to asyncio/trio |
| Async runtime | Configurable (TOML) | Support asyncio + trio + anyio |
| Backpressure | Generator protocol | Zero mechanism needed |
| `async def` | Automatic from effects | Core decoloring proposition |
