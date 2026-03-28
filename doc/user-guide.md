# dx User Guide

> **dx: typed Python. No coloring. Built-in gradients. Shape errors at comptime.**

dx is a Python superset that adds strong typing with HM inference, dimension types, automatic differentiation, effect handlers, and type classes. Write your code once, transpile to PyTorch, JAX, or plain Python.

Valid Python is valid dx. dx extends Python with features that catch bugs at compile time and eliminate boilerplate.

---

## Quick Start

```bash
# Type-check
dx check examples/mnist_full.py

# Transpile to stdout
dx transpile --target pytorch examples/mnist_full.py

# Transpile and run
dx run --target pytorch examples/mnist_full.py
```

Available targets: `python` (default), `pytorch`, `jax`, `mps`.

---

## Core Python Features

dx supports the full Python language. Everything below works exactly as in Python.

### Functions

```python
def greet(name: str) -> str:
    return f"Hello, {name}!"

def add(x, y):
    return x + y
```

Type annotations are optional — dx infers types via Hindley-Milner.

### Classes

```python
class Point:
    x: float = 0.0
    y: float = 0.0

p = Point(x=1.0, y=2.0)
print(p.x)  # 1.0
```

### Control Flow

```python
for i in range(10):
    if i % 2 == 0:
        print(f"{i} is even")

while condition:
    process()
```

### List Comprehensions

```python
squares = [x * x for x in range(10)]
evens = [x for x in range(20) if x % 2 == 0]
```

### F-strings

```python
name = "dx"
version = 0.1
print(f"{name} v{version:.1f}")
```

### Pattern Matching

```python
match command:
    case "quit":
        exit()
    case "help":
        show_help()
    case other:
        print(f"unknown: {other}")
```

### Slicing

Full Python slicing syntax:

```python
xs = [10, 20, 30, 40, 50]
xs[1:3]    # [20, 30]
xs[:2]     # [10, 20]
xs[3:]     # [40, 50]
xs[::2]    # [10, 30, 50]
xs[::-1]   # [50, 40, 30, 20, 10] — reverse
xs[-2:]    # [40, 50]

s = "hello"
s[::-1]    # "olleh"
```

### `*args` and `**kwargs`

```python
def sum_all(*args):
    total = 0
    for x in args:
        total = total + x
    return total

def greet(**kwargs):
    if "name" in kwargs:
        return "hello " + kwargs["name"]
    return "hello stranger"

# Mixed: positional + *args + **kwargs
def flexible(a, b, *args, **kwargs):
    total = a + b
    for x in args:
        total = total + x
    if "bonus" in kwargs:
        total = total + kwargs["bonus"]
    return total

flexible(1, 2, 3, 4, bonus=10)  # 20

# Unpacking at call site
nums = [10, 20, 30]
add3(*nums)

d = {"name": "alice", "age": 30}
info(**d)
```

### Keyword-Only Parameters

Parameters after `*` must be passed by keyword:

```python
def greet(name, *, greeting="Hello"):
    return f"{greeting}, {name}!"

greet("Alice")                   # Hello, Alice!
greet("Bob", greeting="Hi")     # Hi, Bob!

def divide(a, b, *, precise):
    if precise:
        return a / b
    return a // b

divide(7, 2, precise=True)   # 3.5
```

### Generators and Yield

```python
def count_up(n):
    i = 0
    while i < n:
        yield i
        i = i + 1

list(count_up(5))  # [0, 1, 2, 3, 4]

# yield from
def inner():
    yield 1
    yield 2

def outer():
    yield 0
    yield from inner()
    yield 3

list(outer())  # [0, 1, 2, 3]

# Infinite generators
def fibonacci():
    a, b = 0, 1
    while True:
        yield a
        a, b = b, a + b

# send() to generator
def accumulator():
    total = 0
    while True:
        x = yield total
        if x is None:
            break
        total = total + x
```

### Exception Handling

Full `try`/`except`/`else`/`finally` with `raise`/`raise from`/bare `raise`:

```python
try:
    x = 1 / 0
except ZeroDivisionError:
    x = -1

# Multiple except clauses
try:
    z = some_list[100]
except IndexError:
    z = 99
except TypeError:
    z = 88

# try/except/else/finally
try:
    v = compute()
except Exception:
    handle_error()
else:
    handle_success()
finally:
    cleanup()

# raise / raise from / bare raise
raise ValueError("bad input")
raise RuntimeError("wrapped") from original_error
raise  # re-raise current exception
```

### Walrus Operator (`:=`)

Assignment expressions:

```python
if (n := len(data)) > 5:
    print(f"long list: {n}")

while (line := read_line()) != "":
    process(line)

# In list comprehension filter
evens_doubled = [y for x in numbers if (y := x * 2) > 6]
```

### `global`, `nonlocal`, `del`, `assert`

```python
counter = 0
def increment():
    global counter
    counter += 1

def make_counter():
    x = 0
    def inc():
        nonlocal x
        x += 1
        return x
    return inc

del x
del d["key"]
del lst[2]

assert x > 0, "x must be positive"
```

### `async for` / `async with`

```python
async def async_gen():
    yield 1
    yield 2

async def main():
    async for x in async_gen():
        print(x)

    async with AsyncCtx() as ctx:
        await ctx.do_work()
```

---

## Language Extensions

### Dimension Types

Annotate tensors with concrete dimensions. The compiler verifies shape compatibility at compile time.

```python
class Net:
    w1: Tensor[128, 784] = None
    b1: Tensor[128] = None
    w2: Tensor[10, 128] = None
    b2: Tensor[10] = None

def forward(net: Net, x: Tensor[784]):
    h = relu(net.w1 @ x + net.b1)       # [128,784] @ [784] -> [128]
    return softmax(net.w2 @ h + net.b2)  # [10,128] @ [128] -> [10]
```

Dimension mismatches are caught before transpilation:

```
examples/mnist.py:33:5: error: type mismatch: expected 128, got 228
```

Matrix multiplication propagates dimensions: `Tensor[m,k] @ Tensor[k,n]` produces `Tensor[m,n]`.
If the inner dimensions don't match, the compiler reports an error.

**Three levels of dimension inference**:

1. **Factory literals** (zero annotation): `np.random.randn(784, 128)` infers `Tensor[784, 128]`
2. **Type stubs** (`.pyi` files): stubs for numpy, torch, jax propagate dimensions through operations
3. **File header inspection**: `np.load("train.npy")` reads the file header to infer shape

**Broadcasting** is fully implemented (rank extension, dim=1 broadcast, 3D, nat-var, 0-d scalar).

### Leibniz Derivative

Compute gradients using mathematical notation:

```python
def train_step(net, x, label, lr):
    grads = d loss_fn(net, x, label) / d net
    return net - lr * grads
```

`d f(args) / d arg` transpiles to the target's autodiff:
- PyTorch: `torch.func.grad(f, argnums=0)(args)`
- JAX: `jax.grad(f, argnums=0)(args)`
- Python: `dx_grad(f)(args)` (built-in reverse-mode AD runtime)

The `argnums` index is computed automatically from the position of the differentiation variable in the argument list.

### Value Classes

Classes with only typed fields become lightweight value objects with arithmetic:

```python
class Net:
    w1: Tensor[128, 784] = None
    b1: Tensor[128] = None
    w2: Tensor[10, 128] = None
    b2: Tensor[10] = None
```

This enables `net - lr * grads` for gradient updates. The transpiler generates:
- **PyTorch**: Plain class with `__slots__`, explicit field-by-field arithmetic, and pytree registration (compatible with `torch.compile`)
- **JAX**: `NamedTuple` with arithmetic (native pytree support)

---

## Effect Handlers

Effect handlers let you define custom control flow patterns. An effect is a class with a `handle` method that intercepts `perform` calls.

### Single-Shot Effects

Single-shot handlers intercept an operation and return a value:

```python
class Counter:
    def __init__(self):
        self.count = 0
    def handle(self, req):
        op = req[0]
        if op == "Counter.inc":
            self.count += 1
            return self.count
        return None

with Counter():
    a = perform Counter.inc()  # 1
    b = perform Counter.inc()  # 2
    c = perform Counter.inc()  # 3
```

### State Effect

```python
class State:
    def __init__(self, init):
        self.val = init
    def handle(self, req):
        op = req[0]
        if op == "State.get":
            return self.val
        if op == "State.put":
            self.val = req[1]
            return None
        return None

with State(0):
    perform State.put(42)
    x = perform State.get()   # 42
```

### Nested Handlers

Multiple handlers can be composed:

```python
logger = Logger()
state = State(0)
with state:
    with logger:
        perform State.put(42)
        x = perform State.get()
        perform Logger.log(f"state is {x}")
```

### Effect Forwarding

Handlers can forward unrecognized operations to outer handlers via `_UNHANDLED`:

```python
class Logger:
    def handle(self, req):
        if req[0] == "Logger.log":
            self.log.append(req[1])
            return None
        return _UNHANDLED  # forward to outer handler

class State:
    def handle(self, req):
        if req[0] == "State.get":
            return self.val
        if req[0] == "State.put":
            self.val = req[1]
            return None
        return _UNHANDLED

# Three levels deep — each handler handles its own ops
with logger:
    with state:
        with counter:
            c = perform Counter.inc()
            perform State.put(c * 10)
            perform Logger.log(f"count={c}")
```

### Multi-Shot Effects (Nondeterminism)

The `with multi` keyword enables handlers to call the continuation multiple times:

```python
class Amb:
    def handle(self, req, k):
        if req[0] == "Amb.flip":
            k(True)    # first branch
            k(False)   # second branch

with multi Amb():
    x = perform Amb.flip()
    y = perform Amb.flip()
    print(f"{x} {y}")
# Prints: True True, True False, False True, False False
```

This enables backtracking search (e.g., N-Queens solver):

```python
class Amb:
    def handle(self, req, k):
        if req[0] == "Amb.choose":
            for x in req[1]:
                k(x)

with multi Amb():
    col = perform Amb.choose(list(range(n)))
    # ... constraint checking with backtracking
```

---

## Type Classes

Haskell-style type classes with `class`, `instance`, and `where` constraints.

### Defining a Type Class

```python
class Show(a):
    def show(x: a) -> str: ...
```

### Providing Instances

```python
instance Show(int):
    def show(x):
        return str(x)

instance Show(float):
    def show(x):
        return f"{x:.2f}"

instance Show(bool):
    def show(x):
        return "true" if x else "false"
```

### Using Type Class Methods

```python
print(show(42))       # 42
print(show(3.14159))  # 3.14
print(show(True))     # true
```

dx dispatches to the correct instance at compile time based on the argument type.

### `where` Constraints

Constrain function parameters to types with specific instances:

```python
def show_twice(x) where Show(a):
    return show(x) + " " + show(x)

# Multiple constraints
def show_if_equal(x, y) where Eq(a), Show(a):
    if eq(x, y):
        return show(x) + " == " + show(y)
    return show(x) + " != " + show(y)

# With return type
def describe(x) -> str where Show(a):
    return "value: " + show(x)
```

### User-Defined Class Instances

```python
class Point:
    x: float = 0.0
    y: float = 0.0

instance Show(Point):
    def show(p):
        return f"({p.x}, {p.y})"

print(show(Point(x=1.0, y=2.0)))  # (1.0, 2.0)
```

---

## Smooth Primitives (Custom Differentiable Functions)

Most functions work with `d f(x) / d x` automatically — the AD runtime traces arithmetic and numpy operations through the tape. `@smooth_primitive` is needed only when you want the compiler to generate an optimized backward pass at compile time (one closure instead of N tape ops).

### Autodiscovery Mode

Decorate a function with `@smooth_primitive`. The compiler symbolically differentiates the body and generates the backward pass automatically:

```python
@smooth_primitive
def square(x):
    return x * x

g = d square(3.0) / d x   # 6.0 — compiler derived d/dx(x²) = 2x
```

Works with complex math:

```python
@smooth_primitive
def gelu(x):
    return 0.5 * x * (1.0 + np.tanh(np.sqrt(2.0 / np.pi) * (x + 0.044715 * x ** 3)))
```

**Supported operations**: arithmetic (`+`, `-`, `*`, `/`, `**`), `np.exp`, `np.log`, `np.sqrt`, `np.sin`, `np.cos`, `np.tanh`, `np.abs`, ternary (`a if cond else b`). Chain rule applied automatically.

**Safety**: if the compiler encounters an expression it cannot differentiate (unknown function call, indexing, loops), it emits a warning and suggests providing `@backward`. It also errors when the derivative is zero but the body clearly references the parameter — preventing silent incorrect gradients.

### Multi-Parameter Primitives

For functions with multiple parameters, the compiler generates one partial derivative per parameter (jacobian rows) and emits a backward that propagates gradients to each input independently:

```python
@smooth_primitive
def weighted(x, w):
    return x * w

gx = d weighted(3.0, 5.0) / d x   # 5.0 — ∂(x*w)/∂x = w
gw = d weighted(3.0, 5.0) / d w   # 3.0 — ∂(x*w)/∂w = x
```

Parameters with zero derivatives are eliminated at compile time (no code emitted).

### Explicit Backward (`@backward`)

When autodiscovery can't handle the body (e.g., complex control flow), provide the backward pass explicitly:

```python
@smooth_primitive
def my_relu(x):
    return x if x > 0 else 0.0

@backward(my_relu)
def my_relu_bwd(x, dout):
    return dout if x > 0 else 0.0

g = d my_relu(3.0) / d x    # 1.0
g = d my_relu(-2.0) / d x   # 0.0
```

The backward function receives the original inputs and the incoming gradient `dout`, and returns the gradient to propagate. For multi-parameter functions, return a tuple:

```python
@backward(weighted)
def weighted_bwd(x, w, dout):
    return (w * dout, x * dout)  # (∂f/∂x * dout, ∂f/∂w * dout)
```

### When to Use `@smooth_primitive`

- **Don't need it** for most code — `d f(x) / d x` works on any function composed of standard operations (the AD runtime traces everything through the tape)
- **Use it** when you want a compile-time optimized backward (single closure vs N tape ops)
- **Use it** for operations opaque to the tape (FFI, custom C extensions)
- On `pytorch`/`jax` targets, `d f(x) / d x` uses the framework's own AD — `@smooth_primitive` is rarely needed

---

## Reverse-Mode AD Runtime

For the `python` target, dx emits a complete reverse-mode AD runtime:

- `_DxTape` — records operations during forward pass
- `_DxVar` — wraps values on the tape with gradient tracking
- `dx_grad(f)` — returns a function that computes gradients via tape backward

This enables `d f(x) / d x` without any ML framework. Neural network training works on plain Python + numpy.

---

## Backend Configuration

Each target is described by a TOML file in `backends/`. The transpiler auto-discovers `backends/<target>.toml`.

### TOML Sections

| Section | Purpose | Example |
|---------|---------|---------|
| `[backend]` | Name and optional rules file | `name = "pytorch"` |
| `[preamble]` | Import lines emitted at file top | `imports = ["import torch"]` |
| `[member_rewrites]` | Rewrite member access paths | `"np.exp" = "torch.exp"` |
| `[call_wrapping]` | Wrap call results | `wrapper = "jnp.array"` |
| `[[strip_imports]]` | Remove source imports replaced by preamble | `path = ["numpy"], alias = "np"` |
| `[type_rewrites]` | Rewrite type annotations | `"Tensor" = "torch.Tensor"` |
| `[derivative]` | Autodiff function and keyword | `grad_function = "torch.func.grad"` |
| `[value_class]` | Value class emission style | `style = "pytree"` |
| `[namedtuple_arithmetic]` | Scalar guard for `__mul__` | `scalar_guard = "not isinstance(other, tuple)"` |
| `[jit]` | JIT compilation wrapping | `template = "{name} = torch.compile({name})"` |
| `[builtin_expansions.*]` | Multi-line builtin call expansions | `lines = [...]` |
| `[function_rewrites.*]` | Replace function body (raw strings) | `body = ["return F.relu(x)"]` |

### Example: pytorch.toml (excerpt)

```toml
[backend]
name = "pytorch"
rules = "backends/pytorch_rules.dx"

[preamble]
imports = [
    "import torch",
    "import torch.nn.functional as F",
    "from torch.utils._pytree import register_pytree_node, tree_map",
]

[member_rewrites]
"np.exp"    = "torch.exp"
"np.log"    = "torch.log"
"np.zeros"  = "torch.zeros"
"np.random.randn" = "torch.randn"

[derivative]
grad_function   = "torch.func.grad"
argnums_keyword = "argnums"

[value_class]
style = "pytree"

[jit]
enabled   = true
template  = "{name} = torch.compile({name})"
functions = ["train_step"]
```

### Custom Backends

Use `--backend` to point to any TOML file:

```bash
dx transpile --backend my_backend.toml examples/mnist_full.py
```

To create a new backend, copy an existing TOML and modify. The minimum required fields are `[backend].name`, `[preamble].imports`, and `[derivative]`.

---

## Target-Specific Rewrites

### `rewrite` keyword

Replace a function body for a specific target. The original `def` is the default.

```python
def cross_entropy(scores, label):
    return -np.log(softmax(scores)[label] + 1e-12)

rewrite cross_entropy(scores, label) for pytorch:
    return F.cross_entropy(scores.unsqueeze(0), label.unsqueeze(0))

rewrite cross_entropy(scores, label) for jax:
    return -jnp.log(jax.nn.softmax(scores)[label] + 1e-12)
```

When transpiling with `--target pytorch`, the PyTorch rewrite replaces the original body. For `--target python`, the original is used.

The rewrite body is **target code** (not dx) — it is copied verbatim into the output without further transformation.

### External Rules Files

Keep rewrites out of the main source. In the TOML config:

```toml
[backend]
name = "pytorch"
rules = "backends/pytorch_rules.dx"
```

The rules file contains only `rewrite` statements:

```python
# backends/pytorch_rules.dx
rewrite relu(x) for pytorch:
    return F.relu(x)

rewrite cross_entropy(scores, label) for pytorch:
    return F.cross_entropy(scores.unsqueeze(0), label.unsqueeze(0))
```

The main source file stays clean — no target-specific code.

**Precedence** (highest to lowest):
1. TOML `[function_rewrites]` — project-level override
2. Source-level `rewrite` or rules file `rewrite`
3. Original `def` body

### `comptime if` — Compile-Time Conditionals

Select code based on the transpilation target. Only the matching branch is emitted.

```python
def relu(x):
    comptime if TARGET == "pytorch":
        return F.relu(x)
    elif TARGET == "jax":
        return jax.nn.relu(x)
    else:
        return x * (x > 0)
```

`TARGET` is a built-in compile-time variable set to the current target name (`"python"`, `"pytorch"`, `"jax"`, `"mps"`, etc.).

Unlike `rewrite`, `comptime if` can appear **inside** a function body, allowing you to mix shared and target-specific code:

```python
def forward(net, x):
    h = net.w1 @ x + net.b1        # shared
    comptime if TARGET == "pytorch":
        h = F.relu(h)              # target-specific
    else:
        h = h * (h > 0)            # default
    return net.w2 @ h + net.b2     # shared
```

---

## Builtin Expansions

`load_mnist()` expands to framework-specific data loading at transpile time:

```python
(train_images, train_labels, test_images, test_labels) = load_mnist()
```

Each backend TOML defines the expansion. For PyTorch it becomes torchvision dataset loading; for MPS it adds `.to(device)` calls.

---

## Available Targets

### `python` (default)

Plain Python output. No framework dependencies. Uses `numpy` as written. Includes built-in AD runtime for `d/d` syntax.

```bash
dx transpile examples/mnist_full.py
```

### `pytorch`

PyTorch with `torch.compile` JIT. Value classes use pytree registration for Dynamo compatibility.

```bash
dx transpile --target pytorch examples/mnist_full.py
dx run --target pytorch examples/mnist_full.py
```

Key transformations:
- `np.*` becomes `torch.*`
- `d f(x) / d x` becomes `torch.func.grad(f)(x)`
- Value classes become pytree-registered plain classes
- `train_step` wrapped with `torch.compile`
- `load_mnist()` expands to torchvision data loading

### `jax`

JAX with `jit` compilation. Value classes use `NamedTuple` (JAX native pytree).

```bash
dx transpile --target jax examples/mnist_full.py
dx run --target jax examples/mnist_full.py
```

Key transformations:
- `np.*` becomes `jnp.*`
- `np.random.*` results wrapped in `jnp.array()`
- `d f(x) / d x` becomes `jax.grad(f)(x)`
- `train_step` wrapped with `jit`

### `mps` (Apple Silicon)

PyTorch with MPS GPU acceleration. All tensors automatically placed on MPS device with CPU fallback.

```bash
dx transpile --target mps examples/mnist_full.py
dx run --target mps examples/mnist_full.py
```

Same as `pytorch` plus:
- `torch.device('mps')` with automatic CPU fallback
- `torch.randn` and `torch.zeros` patched to create on device
- MNIST data loaded directly to device

---

## CLI Reference

```
dx <command> [options] <file>

Commands:
  check <file>                    Type-check a .dx or .py file
  transpile [--target T] <file>   Transpile to target (stdout)
  run [--target T] <file>         Transpile and execute with python3
  parse <file>                    Parse and dump AST

Options:
  --target, -t <target>           python | pytorch | jax | mps
  --backend, -b <file.toml>      Custom backend TOML config

  version                         Show version
  help                            Show help
```

`dx run` writes the transpiled output to a temp file and executes it with `python3`. Dimension errors block transpilation; type warnings are printed but don't block.

---

## LSP Server

dx includes a Language Server Protocol implementation with 7 capabilities:

- **Diagnostics** — type errors, dimension mismatches shown inline
- **Hover** — inferred types on hover
- **Go to definition** — jump to function/class definitions
- **Find references** — all usages of a symbol
- **Completions** — context-aware autocompletion
- **Code actions** — quick fixes
- **Severity levels** — errors vs warnings

---

## Project Structure

```
dx-04/
├── backends/
│   ├── pytorch.toml          # PyTorch backend config
│   ├── pytorch_rules.dx      # PyTorch function rewrites
│   ├── jax.toml              # JAX backend config
│   ├── jax_rules.dx          # JAX function rewrites
│   ├── mps.toml              # MPS (Apple GPU) backend config
│   └── mps_rules.dx          # MPS function rewrites
├── stubs/
│   ├── numpy.pyi             # numpy dimension stubs (269 lines)
│   ├── torch.pyi             # PyTorch stubs (317 lines)
│   └── jax.pyi               # JAX stubs (425 lines)
├── examples/
│   └── mnist_full.py         # MNIST classifier (97% accuracy)
├── crates/
│   ├── dx-ir/                # AST / Untyped IR / Type system
│   ├── dx-parser/            # Lexer + Pratt parser
│   ├── dx-check/             # Type checker (HM + dimensions + effects)
│   ├── dx-emit/              # Python emitter + backend config + AD runtime
│   └── dx-cli/               # CLI binary + integration tests
└── doc/
    └── user-guide.md         # This file
```

---

## Complete Example

`examples/mnist_full.py` — a 95-line MNIST classifier that achieves 97% accuracy on all targets:

```python
import numpy as np

class Net:
    w1: Tensor[128, 784] = None
    b1: Tensor[128] = None
    w2: Tensor[10, 128] = None
    b2: Tensor[10] = None

def relu(x):
    return x * (x > 0)

def softmax(x):
    e = np.exp(x - np.max(x))
    return e / np.sum(e)

def logits(net: Net, x: Tensor[784]):
    h = relu(net.w1 @ x + net.b1)
    return net.w2 @ h + net.b2

def cross_entropy(scores, label):
    return -np.log(softmax(scores)[label] + 1e-12)

def loss_fn(net, x, label):
    return cross_entropy(logits(net, x), label)

def train_step(net, x, label, lr):
    grads = d loss_fn(net, x, label) / d net
    return net - lr * grads
```

No PyTorch imports, no JAX imports, no framework-specific code.
Target-specific optimizations (`F.relu`, `F.cross_entropy`) live in `backends/*_rules.dx`.

```bash
dx run --target pytorch examples/mnist_full.py   # 97.2% accuracy
dx run --target jax examples/mnist_full.py        # 97.0% accuracy
```

---

## Feature Summary

| Feature | Status | Tests |
|---------|--------|-------|
| Functions, classes, control flow | Complete | 3 |
| Type annotations + HM inference | Complete | 23 |
| Dimension types (`Tensor[m, n]`) | Complete | 23+ |
| Leibniz derivative (`d f(x) / d x`) | Complete | 3 |
| Value classes (record arithmetic) | Complete | 1 |
| Effect handlers (single-shot) | Complete | 4 |
| Effect forwarding (`_UNHANDLED`) | Complete | 3 |
| Multi-shot effects (`with multi`) | Complete | 2 |
| Type classes (`class`/`instance`/`where`) | Complete | 4 |
| Smooth primitives (autodiscovery) | Complete | 3 |
| Smooth primitives (fused backward) | Complete | 1 |
| Generators (`yield`, `yield from`, `send`) | Complete | 1 |
| `try`/`except`/`else`/`finally`/`raise` | Complete | 1 |
| `*args` / `**kwargs` | Complete | 1 |
| Slicing (`[1:3]`, `[::-1]`) | Complete | 1 |
| Walrus operator (`:=`) | Complete | 1 |
| Keyword-only parameters (`*` separator) | Complete | 1 |
| `global` / `nonlocal` / `del` / `assert` | Complete | 2 |
| `async for` / `async with` | Complete | 1 |
| Multi-target (PyTorch/JAX/MPS) | Complete | 13 |
| LSP server | Complete | — |
| **Total** | | **307** |
