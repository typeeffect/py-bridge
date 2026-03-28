# Analisi Multi-target PyTorch ↔ JAX

## Infrastruttura esistente

Il sistema attuale è già config-driven via TOML con:
- `member_rewrites` (np.exp → torch.exp / jnp.exp)
- `call_wrapping` (es. np.random → funzione wrapper)
- `builtin_expansions` (load_mnist → codice framework-specific)
- `function_rewrites` (body replacement per target)
- `type_rewrites` (Tensor → torch.Tensor / jnp.ndarray)
- `jit` config (torch.compile vs jax.jit)
- `derivative` config (torch.func.grad vs jax.grad)

---

## Decisione strategica: non tradurre il boilerplate

### Il vero valore di dx non è la traduzione

dx ha quattro asset unici:
1. **Strong typing con HM inference** — tipi si propagano, annoti poco, errori a compile time
2. **No function coloring** — in dx non esiste `async/await`. L'I/O è un effect, le chiamate sono normali. Il compilatore inferisce l'effetto IO e emette `async def` + `await` nel Python generato. Il decoloring è nel linguaggio sorgente, dove conta. Emissione a 3 livelli: chiamata diretta → `await`, HOF con effetto risolto al call site → monomorphize, HOF/callback con effetto non risolvibile → `_maybe_await()` runtime check (~50ns).
3. **Dimension typing** — cattura shape bugs prima del training (ML)
4. **Leibniz AD + effects** — `d loss(w,x,y) / d w`, probabilistic programming (ML)

Nessuno di questi richiede tradurre `nn.Module` ↔ `flax.linen`. Tradurre boilerplate è un **maintenance trap**: ogni release di PyTorch/JAX/Flax rompe i rewrite, e si rincorre per sempre.

### Posizionamento: due cerchi concentrici

```
┌──────────────────────────────────────────┐
│  dx: typed Python + no function coloring │  ← general purpose
│                                          │
│  ┌──────────────────────────────────┐    │
│  │  + dimension typing              │    │  ← ML / scientific
│  │  + d f(x) / d x                 │    │
│  │  + effect handlers              │    │
│  └──────────────────────────────────┘    │
└──────────────────────────────────────────┘
```

Il cerchio esterno cattura utenti (tutti i dev Python). Il cerchio interno li convince che dx non è "yet another mypy".

**Pitch**: *"dx: typed Python. No async. Built-in gradients. Shape errors at comptime."*

### Perché M1 (nn.Module mapping) è una trappola

Sembra semplice finché non si considerano:
- `register_buffer`, `register_parameter`, hooks, `train()`/`eval()` mode
- `nn.ModuleList`, `nn.ModuleDict`, `nn.Sequential`
- Custom `__init__` con logica condizionale
- Mixed precision, gradient checkpointing, DDP wrapping

Ognuno è un caso edge che richiede settimane. E il giorno dopo PyTorch 2.7 cambia l'API.

### La strategia giusta

**dx transpila solo la matematica. Il boilerplate resta nel framework target.**

```python
# ── math.dx (dx type-checks this) ──────────────
def forward(x: Tensor[b, 784], w1: Tensor[784, 128], w2: Tensor[128, 10]) -> Tensor[b, 10]:
    h = relu(x @ w1)
    return h @ w2

def loss(pred: Tensor[b, 10], target: Tensor[b]) -> float:
    return cross_entropy(pred, target)
```

```python
# ── train.py (user writes this, framework-native) ──
import torch
from math_generated import forward, loss  # dx output

model = torch.nn.ParameterDict({"w1": ..., "w2": ...})
optimizer = torch.optim.Adam(model.parameters(), lr=1e-3)
for batch in dataloader:
    pred = forward(batch.x, model["w1"], model["w2"])
    l = loss(pred, batch.y)
    l.backward()
    optimizer.step()
```

### Il pitch diventa più forte

Invece di: *"write once, run on PyTorch or JAX"* (promessa impossibile da mantenere)

Diventa: *"dx type-checks your math, catches shape bugs at compile time, and emits clean Python for any framework"*

Il secondo è credibile, verificabile, e non richiede manutenzione infinita.

---

## Fattibilità M1-M6

### M1: `nn.Module` ↔ `flax.linen` class mapping — TAGLIATO

**Problema**: PyTorch usa classi mutabili con `__init__` + `forward`, Flax usa classi immutabili con `@nn.compact` + `__call__`.

**Effort reale**: 1-2 settimane per il caso base, ma i casi edge (multiple inheritance, `register_buffer`, `ModuleList`, DDP) lo rendono un progetto open-ended.

**Verdetto**: tagliato. Il gap semantico tra stateful (PyTorch) e funzionale (Flax) è troppo profondo per una traduzione meccanica affidabile.

---

### M2: Training loop idioms — TAGLIATO

**Problema**: DataLoader (PyTorch) vs tfds/grain (JAX), training loop boilerplate completamente diverso.

**Realtà**: il training loop è il codice che gli utenti **vogliono** controllare. Tradurlo è fragile e poco utile.

**Verdetto**: tagliato. Opzionalmente: snippet templates (`dx init --pytorch`, `dx init --jax`) per scaffolding.

---

### M3: Device management — TEMPLATE ONLY

**Problema**: `torch.device("cuda")` / `.to(device)` vs `jax.devices()` / nessun `.to()` esplicito.

**Verdetto**: un commento `# TODO: .to(device)` nel codice generato basta. Non vale la complessità nell'emitter.

---

### M4: Stubs top-50 ops — TENERE (unico M necessario)

**Problema**: `torch.nn.functional` ha ~200 ops, `jax.nn` ha ~80. Le API differiscono in nomi, ordine args, kwargs.

Questo è l'unico pezzo che serve davvero, ed è quasi gratis con l'infrastruttura TOML esistente.

**Top-50 ops da coprire** (per copertura 90% codice ML):
- Attivazioni: relu, gelu, silu, softmax, sigmoid, tanh (6) — già mappati
- Linear: linear, conv1d, conv2d, batch_norm, layer_norm, dropout (6)
- Loss: cross_entropy, mse_loss, nll_loss, binary_cross_entropy (4)
- Tensor: reshape, view, permute, transpose, squeeze, unsqueeze, cat, stack, split (9)
- Reduce: sum, mean, max, min, argmax, argmin (6)
- Math: matmul, bmm, einsum, norm, clamp (5)
- Init: zeros, ones, randn, rand, arange, linspace (6)
- Other: embedding, pad, interpolate, scatter, gather, where, masked_fill (7)

**Modifica emitter necessaria**: ~50 righe per supportare `arg_map` in config:
```toml
[[op_rewrites]]
from = "F.linear"
to_pytorch = "F.linear"
to_jax = "lambda x, w, b=None: x @ w.T + (b if b is not None else 0)"
```

**Effort**: 1 settimana. 2 giorni per infrastruttura arg_map, 3 giorni per scrivere/testare i 50 mapping.

---

### M5: Optimizer mapping — TAGLIATO

**Problema**: `torch.optim.Adam(params, lr=1e-3)` vs `optax.adam(1e-3)` + `opt_state = opt.init(params)`.

**Verdetto**: tagliato. Il gap stateful (PyTorch) vs funzionale (Optax) è semantico, non sintattico. L'utente scrive 3 righe di optimizer nel framework target.

---

### M6: Checkpointing — TAGLIATO

**Problema**: `torch.save(model.state_dict(), path)` vs `orbax.checkpoint.save(params, path)`.

**Verdetto**: tagliato. 3 righe che l'utente copia dai docs del framework.

---

## Riepilogo finale

| Gap | Verdetto | Motivo |
|-----|----------|--------|
| **M4** Stubs ops | **Tenere** | `np.exp → torch.exp` è stabile, meccanico, necessario |
| **M3** Device | Template only | Un commento nel codice generato basta |
| **M1** nn.Module | Tagliato | Troppo fragile, troppo framework-specific |
| **M2** Training loop | Tagliato | Utenti vogliono controllo diretto |
| **M5** Optimizer | Tagliato | Gap semantico stateful vs funzionale |
| **M6** Checkpoint | Tagliato | 3 righe da docs |

**Unica implementazione necessaria**: M4 (stubs ops) — 1 settimana.

**Le ~3 settimane risparmiate** vanno su ciò che determina l'adozione:
1. PyPI packaging (`pip install dx-lang`)
2. VS Code extension
3. Messaggi d'errore leggibili (linea sorgente, non codice generato)
4. Tutorial before/after con shape bug reale
