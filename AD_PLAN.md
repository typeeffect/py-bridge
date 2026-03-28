# AD Strategy — da tape a zero-overhead

## Stato attuale

`d f(x) / d x` sul target `python` usa **operator overloading con tape** (~200 righe di runtime emesso):

1. `dx_grad(f)` wrappa l'argomento in `_DxVar`
2. Sostituisce `numpy` con `_DxNumpy` (intercetta ogni op)
3. Esegue la funzione — ogni operazione registra una backward closure sul tape
4. `tape.backward()` percorre le closure in ordine inverso

**Vantaggi**: funziona con qualsiasi codice Python, loop, ricorsione, control flow.

**Problemi**:
- Overhead Python per ogni op scalare (~50-100x vs nativo)
- Memoria O(n) per il tape (n = numero di operazioni)
- Per funzioni scalari semplici (es. Babylonian sqrt) è overkill

Sui target `pytorch`/`jax`, `d/d` emette `torch.func.grad`/`jax.grad` — il framework gestisce tutto.

---

## Le 4 fasi

### Fase 0: Tape (DONE — v0.1)

Operator overloading con `_DxVar`/`_DxTape`/`_DxNumpy`.

Funziona per tutto. Baseline corretta. Performance accettabile per tensori (overhead amortizzato su operazioni grandi). Lenta per scalari.

**Stato**: implementato, 3 integration test (scalar, net loss, MNIST).

### Fase 1: Forward-mode con Dual Numbers (v0.2, 2-3 giorni)

Per `d f(x) / d x` dove `x` è scalare → dual numbers invece del tape.

**Componenti**:

```
_DxDual(primal, tangent)     ~30 righe — classe con __add__, __mul__, ecc.
_DxDualNumpy                 ~40 righe — intercetta np.exp/log/sin/cos/tanh/sqrt/abs
dx_fwd_grad(fn)              ~10 righe — wrappa input come Dual(x, 1.0), estrae tangent
Emitter: scelta forward/rev  ~20 righe — se singolo arg scalare → forward, altrimenti reverse
```

**Regole di propagazione**:
```python
class _DxDual:
    def __init__(self, p, t):
        self.p = p    # primal (valore)
        self.t = t    # tangent (derivata)
    def __add__(self, other):
        o = other if isinstance(other, _DxDual) else _DxDual(other, 0)
        return _DxDual(self.p + o.p, self.t + o.t)
    def __mul__(self, other):
        o = other if isinstance(other, _DxDual) else _DxDual(other, 0)
        return _DxDual(self.p * o.p, self.p * o.t + self.t * o.p)
    def __truediv__(self, other):
        o = other if isinstance(other, _DxDual) else _DxDual(other, 0)
        return _DxDual(self.p / o.p, (self.t * o.p - self.p * o.t) / (o.p * o.p))
    def __pow__(self, other):
        o = other if isinstance(other, _DxDual) else _DxDual(other, 0)
        return _DxDual(self.p ** o.p, o.p * self.p ** (o.p - 1) * self.t)
    def __neg__(self):
        return _DxDual(-self.p, -self.t)
    # __radd__, __rmul__, __rsub__, __rtruediv__ analoghi
    def __gt__(self, other): return self.p > (other.p if isinstance(other, _DxDual) else other)
    def __lt__(self, other): return self.p < (other.p if isinstance(other, _DxDual) else other)
```

**Numpy per Dual**:
```python
class _DxDualNumpy:
    def exp(self, x):
        xd = x if isinstance(x, _DxDual) else _DxDual(x, 0)
        e = _np.exp(xd.p)
        return _DxDual(e, e * xd.t)
    def log(self, x):
        xd = x if isinstance(x, _DxDual) else _DxDual(x, 0)
        return _DxDual(_np.log(xd.p), xd.t / xd.p)
    def sqrt(self, x):
        xd = x if isinstance(x, _DxDual) else _DxDual(x, 0)
        s = _np.sqrt(xd.p)
        return _DxDual(s, xd.t / (2 * s))
    def sin(self, x):
        xd = x if isinstance(x, _DxDual) else _DxDual(x, 0)
        return _DxDual(_np.sin(xd.p), _np.cos(xd.p) * xd.t)
    def cos(self, x):
        xd = x if isinstance(x, _DxDual) else _DxDual(x, 0)
        return _DxDual(_np.cos(xd.p), -_np.sin(xd.p) * xd.t)
    def tanh(self, x):
        xd = x if isinstance(x, _DxDual) else _DxDual(x, 0)
        t = _np.tanh(xd.p)
        return _DxDual(t, (1 - t*t) * xd.t)
    def abs(self, x):
        xd = x if isinstance(x, _DxDual) else _DxDual(x, 0)
        return _DxDual(_np.abs(xd.p), _np.sign(xd.p) * xd.t)
    # max, sum, etc. delegate a _np per i non-differenziabili
```

**Scelta nell'emitter** (Rust, `python.rs`):
```rust
// Se d f(x) / d x ha un solo argomento e non è annotato Tensor o class → forward
if argnums == 0 && fun_args.len() == 1 && !is_tensor_or_class(arg_type) {
    write!("dx_fwd_grad({})({})", fn_name, args)
} else {
    write!("dx_grad({}, argnums={})({})", fn_name, argnums, args)
}
```

**Vantaggi vs tape**: zero memoria, ~2x overhead (vs ~50x), funziona con loop e ricorsione.

**Limitazioni**: solo scalari. Per tensori/record serve sempre reverse-mode (tape o source-to-source).

**Test**: Babylonian sqrt `d babylon(4.0) / d x` → `0.25`.

### Fase 2: Source-to-Source AD (v0.3, 2-3 settimane)

Trasformazione AST a compile time. Il transpiler emette direttamente la funzione derivata come codice Python — niente tape runtime.

**Idea**: dato un programma:
```python
def f(x):
    a = x * x        # stmt 1
    b = np.sin(a)     # stmt 2
    return b + x      # stmt 3
```

Il transpiler emette:
```python
def f(x):
    a = x * x
    b = np.sin(a)
    return b + x

def f_adjoint(x):
    # ── forward pass (salva intermedi) ──
    a = x * x
    b = np.sin(a)
    _result = b + x
    # ── backward pass (statement in ordine inverso) ──
    _d_result = 1.0
    # stmt 3: return b + x
    _d_b = _d_result
    _d_x = _d_result
    # stmt 2: b = np.sin(a)
    _d_a = _d_b * np.cos(a)
    # stmt 1: a = x * x
    _d_x += _d_a * 2 * x
    return _d_x
```

**Trasformazione per statement**:

| Statement | Forward (salva) | Backward (emetti) |
|-----------|----------------|-------------------|
| `y = a + b` | salva niente | `d_a += d_y; d_b += d_y` |
| `y = a * b` | salva `a`, `b` | `d_a += d_y * b; d_b += d_y * a` |
| `y = a / b` | salva `a`, `b` | `d_a += d_y / b; d_b += -d_y * a / (b*b)` |
| `y = a ** n` | salva `a`, `n` | `d_a += d_y * n * a**(n-1)` |
| `y = np.exp(a)` | salva `y` | `d_a += d_y * y` |
| `y = np.log(a)` | salva `a` | `d_a += d_y / a` |
| `y = np.sin(a)` | salva `a` | `d_a += d_y * np.cos(a)` |
| `y = np.cos(a)` | salva `a` | `d_a += -d_y * np.sin(a)` |
| `y = np.tanh(a)` | salva `y` | `d_a += d_y * (1 - y*y)` |
| `if cond:` | salva `cond` | `if cond: backward(then) else: backward(else)` |
| `for i in range(n):` | salva N iterazioni | backward del loop body N volte (ordine inverso) |
| `return expr` | — | `d_expr = 1.0` (seed) |

**Implementazione (Rust, nuovo file `crates/dx-emit/src/adjoint.rs`)**:

```
1. Analisi: per ogni statement, identifica quali variabili sono lette/scritte
2. Forward pass: emetti gli statement originali + salva le variabili necessarie per il backward
3. Backward pass: visita gli statement in ordine inverso, emetti le regole di aggiornamento adjoint
4. Gestione scope: variabili adjoint `_d_x` inizializzate a 0 all'inizio
```

**Fasi interne**:

1. **Statement-level AD** (settimana 1): assegnamenti semplici `y = expr`, return. Copre ~80% dei casi ML (forward pass lineare).

2. **Control flow** (settimana 2): if/else (salva branch preso), for loop (salva contatore + checkpoint intermedi). Copre Babylonian.

3. **Funzioni nested** (settimana 3): chiamate a funzioni user-defined → emetti l'adjoint anche per quelle (ricorsivo). Chiamate a funzioni esterne → fallback a tape per quel call.

**Scelta nell'emitter**: `d f(x) / d x` prova source-to-source. Se il body contiene costrutti non supportati (yield, try/except, closures complesse) → fallback a tape runtime.

**Vantaggi**: zero overhead runtime, niente tape, il codice emesso è Python puro leggibile. Veloce come codice scritto a mano.

**Limitazioni**: closures con variabili catturate, generatori, eccezioni — fallback a tape.

### Fase 3: Enzyme / LLVM AD (v1.0, post-LLVM backend)

Quando dx compila a LLVM IR, integrare Enzyme per differenziare direttamente l'IR.

- Zero overhead: derivata compilata a codice macchina nativo
- Supporta tutto ciò che LLVM supporta (loop, branch, chiamate)
- Enzyme gestisce automaticamente checkpointing ottimale

**Prerequisito**: LLVM backend funzionante (v1.0 #19).

---

## Confronto performance

| Fase | Babylonian (scalare) | MNIST (tensori) | Memory |
|------|---------------------|-----------------|--------|
| 0. Tape (attuale) | ~50x overhead | ~2x overhead | O(ops) |
| 1. Dual numbers | ~2x overhead | N/A (usa tape) | O(1) |
| 2. Source-to-source | ~1.5x overhead | ~1.2x overhead | O(save) |
| 3. Enzyme/LLVM | ~1x (nativo) | ~1x (nativo) | Ottimale |

Note: per tensori il tape overhead è basso perché ogni op (matmul, etc.) è già O(n²/n³) — il costo del wrapping è trascurabile. Source-to-source e Enzyme brillano sui programmi scalari.

---

## Quando usare cosa

| Caso d'uso | Fase migliore | Perché |
|------------|--------------|--------|
| `d f(x) / d x`, x scalare | 1 (dual) | Zero memoria, O(1) |
| `d loss(net, x, y) / d net`, tensori | 0 (tape) → 2 (s2s) | Reverse-mode necessario |
| Funzioni con loop scalari | 1 (dual) → 2 (s2s) | Loop con dual: corretto e veloce |
| Target pytorch/jax | Framework AD | dx emette `torch.func.grad`/`jax.grad` |
| LLVM backend | 3 (Enzyme) | Il più veloce possibile |

---

## Compatibilità

Ogni fase è **additiva**: il tape runtime resta come fallback universale. L'emitter sceglie la strategia più efficiente che copre il caso:

```
d f(x) / d x
    │
    ├── target pytorch/jax? → framework grad (torch.func.grad / jax.grad)
    │
    ├── target python:
    │     ├── singolo arg scalare? → Fase 1: dual numbers (dx_fwd_grad)
    │     ├── body analizzabile staticamente? → Fase 2: source-to-source (f_adjoint)
    │     └── fallback → Fase 0: tape (dx_grad)
    │
    └── target LLVM? → Fase 3: Enzyme
```

L'utente scrive sempre `d f(x) / d x`. Il compilatore sceglie la strategia. Zero configurazione.
