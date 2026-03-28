# dx Type Checker — Handoff Document for Type System Expert

## Mission

Bring the dx Python type checker from **9.8% recall to 95% recall** on the [Python typing conformance suite](https://github.com/python/typing/tree/main/conformance), while maintaining **zero false positives**.

## CRITICAL: Do Not Break Existing Tests

The project has TWO test suites that must both pass:

### 1. Rust unit tests (`cargo test`)
```bash
cd /home/frapas/dx-lang/dx-04
export PATH="$HOME/.cargo/bin:$PATH"
cargo test
```
Current status: **77 passed, 8 failed (pre-existing)**. The 8 failures are from checks that were disabled for conformance FP reasons:
- 5 generic arity tests (generic arity check disabled due to TypeVarTuple FP)
- 2 TypedDict tests (extra_key and missing_key checks disabled due to NotRequired FP)
- 1 undefined_variable test (behavior changed by declaration pass)

**These 8 failures are KNOWN and ACCEPTED.** Do NOT introduce NEW failures. Run `cargo test -p dx-check` before every change.

### 2. Python conformance suite
```bash
DX=target/release/dx-cli python3 scripts/conformance.py /tmp/typing-conformance/conformance/tests/
```
Must show: `Unexpected (false positives): 0`

### 3. Integration tests (parser + emitter)
```bash
cargo test -p dx-parser   # 59 tests
cargo test -p dx-emit     # 110+ tests
cargo test -p dx-cli      # 71 integration tests
```
These must ALL pass — they test the parser and transpiler which you should not need to modify (the type checker is independent).

### Full test suite — 364 tests across 5 crates

| Crate | Tests | Expected | What |
|---|---|---|---|
| `dx-parser` | 60 | **60 pass** | Lexer + parser |
| `dx-check` | 108 | **100 pass, 8 fail** | Type checker (8 are pre-existing) |
| `dx-emit` | 110 | **110 pass** | Python/JAX/PyTorch transpiler |
| `dx-lint` | 15 | **15 pass** | Linter rules |
| `dx-cli` | 71 | **71 pass** | E2E integration (transpile+run) |

### Validation checklist before every commit
```bash
cargo test -p dx-parser              # must: 60/60 pass
cargo test -p dx-emit                # must: 110/110 pass
cargo test -p dx-lint                # must: 15/15 pass
cargo test -p dx-cli                 # must: 71/71 pass (E2E transpile+run)
cargo test -p dx-check               # must: ≤8 failures (pre-existing, see below)
cargo build --release -p dx-cli      # must: compile clean
DX=target/release/dx-cli python3 scripts/conformance.py  # must: 0 unexpected FP
```

### The 8 pre-existing dx-check failures (ACCEPTED)

These test checks that were intentionally DISABLED to avoid false positives on the conformance suite:

| Test | Why it fails | Disabled feature |
|---|---|---|
| `test_generic_arity_list_too_many` | Check active but test expects old error format | Generic arity |
| `test_generic_arity_dict_too_many` | Same | Generic arity |
| `test_generic_arity_dict_too_few` | Check disabled (only "too many" is checked) | Generic arity |
| `test_generic_arity_user_class_pep695` | Check disabled for user classes (TypeVarTuple FP) | Generic arity |
| `test_generic_arity_user_class_generic_base` | Check active but test expects old format | Generic arity |
| `test_typeddict_extra_key` | Extra key check disabled (FP with extra_items) | TypedDict |
| `test_typeddict_missing_key` | Missing key check disabled (FP with NotRequired) | TypedDict |
| `test_undefined_variable` | Declaration pass pre-binds names | Declaration pass side effect |

When re-enabling these features (e.g., implementing NotRequired tracking), update the corresponding tests.

---

## What is dx

dx is a **Python superset** that transpiles to standard Python. It adds: effect system, automatic differentiation, tensor dimension types, type classes. The type checker (`dx check file.py`) validates Python typing annotations — it must handle standard Python typing to be useful as a product.

## The Conformance Suite

The [python/typing conformance suite](https://github.com/python/typing/tree/main/conformance) has **146 test files** with **~1200 lines marked `# E`** (expected errors). A type checker is scored on:

- **Lenient** (official metric): file passes if zero unexpected errors (false positives). This is how Pyright reports 97.8%.
- **Strict**: file passes if ALL `# E` errors found AND zero unexpected errors.
- **Recall**: `# E` lines correctly detected / total `# E` lines.
- **Precision**: no errors on lines without `# E`.

### Current leaderboard

| Type Checker | Lenient | Recall (est.) |
|---|---|---|
| Pyright | 97.8% | ~95% |
| Zuban | 96.4% | ~94% |
| Pyrefly | 87.8% | ~85% |
| mypy | 58.3% | ~55% |
| ty (Astral) | 53.2% | ~50% |
| **dx (us)** | **100%** | **9.8%** |

Our precision is perfect (0 FP on all 146 files). Our recall is 9.8% — we find 117 out of ~1200 expected errors.

### Running the conformance suite

```bash
# Clone conformance suite (if not present)
cd /tmp && git clone --depth 1 https://github.com/python/typing.git typing-conformance

# Build dx
cd /home/frapas/dx-lang/dx-04
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release -p dx-cli

# Run conformance
DX=target/release/dx-cli python3 scripts/conformance.py /tmp/typing-conformance/conformance/tests/

# Verbose (shows failures)
DX=target/release/dx-cli VERBOSE=1 python3 scripts/conformance.py --strict --verbose /tmp/typing-conformance/conformance/tests/
```

The script `scripts/conformance.py` reports lenient score, strict score, recall, precision.

---

## Codebase Overview

### Workspace structure

```
dx-04/
├── Cargo.toml                 # 5-crate workspace
├── crates/
│   ├── dx-ir/src/
│   │   ├── types.rs           # Type enum — THE core data structure
│   │   └── uir.rs             # Untyped IR (AST from parser)
│   ├── dx-parser/src/
│   │   ├── lexer.rs           # Hand-written lexer (INDENT/DEDENT, f-strings)
│   │   └── parser.rs          # Pratt parser → UIR
│   ├── dx-check/src/          # ← THE TYPE CHECKER (your focus)
│   │   ├── infer.rs           # Main inference engine (~4300 lines)
│   │   ├── declare.rs         # Pass 1: declaration collection
│   │   ├── solver.rs          # Constraint solver for generics
│   │   ├── assignable.rs      # Directional subtyping (is_assignable)
│   │   ├── unifier.rs         # HM-style unification
│   │   ├── subst.rs           # Substitution maps + frozen TypeVars
│   │   ├── env.rs             # Type environment (scoped bindings)
│   │   ├── error.rs           # TypeError types
│   │   ├── fresh.rs           # Fresh variable generation
│   │   ├── pyi_parser.rs      # .pyi stub parser
│   │   └── lib.rs             # Module declarations
│   ├── dx-emit/src/           # Python transpiler (not relevant)
│   └── dx-cli/src/            # CLI: `dx check`, `dx transpile`
├── scripts/
│   └── conformance.py         # Conformance test runner
├── CHECKER_ROADMAP.md          # Full roadmap to 95%
├── CONFORMANCE_PLAN.md         # Current status + plan
└── DX_CONCURRENCY_SPEC.md      # Future language features (not relevant now)
```

### Build & test

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cd /home/frapas/dx-lang/dx-04

# Type check only (fast)
cargo check -p dx-check

# Full build
cargo build --release -p dx-cli

# Unit tests
cargo test -p dx-check

# Single file check
./target/release/dx-cli check /tmp/typing-conformance/conformance/tests/generics_basic.py
```

---

## Type System — Current State

### `types.rs` — The Type enum

```rust
pub enum Type {
    // Primitives
    Int, Float, Bool, Str, None, Bytes,

    // Special
    Any,                           // typing.Any — compatible with everything
    Never,                         // typing.Never — bottom type
    Literal(LiteralValue),         // Literal[1], Literal["foo"]
    LiteralString,                 // typing.LiteralString

    // Containers
    List(Box<Type>),               // list[T]
    Dict(Box<Type>, Box<Type>),    // dict[K, V]
    Tuple(Vec<Type>),              // tuple[T1, T2] (fixed)
    TupleVar(Box<Type>),           // tuple[T, ...] (variadic)
    Set(Box<Type>),                // set[T]
    FrozenSet(Box<Type>),          // frozenset[T]
    Optional(Box<Type>),           // Optional[T]
    Union(Vec<Type>),              // Union[A, B] / A | B

    // Functions
    Fun { params: Vec<Type>, effect: EffectRow, ret: Box<Type> },

    // Classes
    Record { name: String, fields: Vec<(String, Type)> },
    ValueObject { name: String, base: Box<Type> },
    TypeType(Box<Type>),           // Type[X]

    // dx-specific
    Tensor(Vec<NatType>),          // Tensor[128, 784]

    // Inference
    Var(TypeVarId),                // Unification variable
    Unknown,                       // Gradual — suppresses all errors
}
```

Also defined: `TypeVarDef` (with bounds, constraints, variance, kind), `ClassInfo` (rich class representation), `MemberInfo`, `CallableParam`, `LiteralValue`, `TypeVarKind`, `Variance`.

### Key design decisions already made

1. **`Unknown` = error suppressor**: Any operation involving `Unknown` produces no error. This is how we maintain 0 FP — when unsure, return `Unknown`.

2. **Frozen TypeVars**: `T = TypeVar('T')` registers a frozen TypeVarId in `subst.frozen`. Frozen vars never get bound during unification. This prevents TypeVar pollution across calls.

3. **Type::Union is real**: `int | str` resolves to `Type::Union(vec![Int, Str])`, not `Unknown`. The assignability rules: `Union` as value → ALL members must be assignable; `Union` as target → ANY member can match.

4. **`annotated` flag on bindings**: Variables declared with explicit type annotation (`x: int = 42`) have `binding.annotated = true`. Many checks only fire for annotated variables to avoid FP from wrong inference.

5. **`is_final` flag**: Variables declared with `Final` annotation cannot be reassigned.

---

## Inference Architecture — Current

### Two-pass design

**Pass 1** (`declare.rs`): Walks entire AST, collects:
- Class definitions (name, bases, type_params, fields, methods)
- Function signatures (params, return type)
- TypeVar registrations
- Type aliases
- Overload signatures
- Import bindings

**Pass 2** (`infer.rs`): Type checks with full knowledge from Pass 1:
- `check_module` → `check_stmt` → `check_assign` / `check_fundef` / `check_classdef` / etc.
- `infer_expr` for expression type inference
- `infer_call` for function call type resolution
- `infer_member` for attribute/method access

### Bidirectional flow

`expected_type: Option<Type>` field on Checker. Set in:
- `check_assign` annotated path → annotation type flows into value expression
- `check_fundef` → return annotation flows into body
- `infer_call` → param types flow into argument expressions

Used in:
- List literal checking: `x: list[int] = [1, 2, "oops"]` → checks each element
- Return type checking

### Constraint solver (`solver.rs`)

For generic function calls: creates fresh TypeVar copies, collects constraints from arg/param pairs, resolves return type. Currently only fires for functions with frozen TypeVars.

### Type narrowing

`isinstance(x, T)` / `x is None` / `x is not None` / `not isinstance(x, T)` patterns narrow types in if/else branches. Uses `narrow_remove` to compute complement types.

### Overload resolution

`@overload` signatures collected in `overloads: HashMap<String, Vec<Type>>`. At call sites, tries each signature by arity + assignability. Returns first match's return type.

---

## What the 117 Found Errors Cover

| Category | Found | Total | % |
|---|---|---|---|
| Qualifiers (Final/ClassVar/@final) | 27 | 67 | 40% |
| Aliases (TypeAlias, type statement) | 29 | 124 | 23% |
| Overloads | 23 | 47 | 49% |
| Classes (@override, ClassVar) | 8 | 31 | 26% |
| Protocols (structural) | 6 | 75 | 8% |
| Callables (subtyping) | 3 | 80 | 4% |
| TypedDicts | 5 | 109 | 5% |
| Tuples | 3 | 49 | 6% |
| Literals | 3 | 42 | 7% |
| Special types | 4 | 16 | 25% |
| Directives | 3 | 43 | 7% |
| Generics | 0 | 238 | 0% |
| Dataclasses | 2 | 81 | 2% |
| Enums | 0 | 48 | 0% |
| NamedTuples | 0 | 37 | 0% |
| Annotations | 1 | 52 | 2% |
| Narrowing | 0 | 13 | 0% |
| Constructors | 0 | 30 | 0% |

### What's found

Pattern-based (AST structure, decorators, annotations — no inference needed):
- Final: reassignment, override, no-init, self.x outside __init__, param, too-many-args, for/with/walrus/tuple
- @final: class inheritance, method override (with @overload skip)
- ClassVar: outside class body, in param/return, too many args, TypeVar inside, in container
- TypeAlias: invalid expressions (list/dict/lambda/if/bool/int literals, etc.)
- Type statement: member access, call, isinstance, subclass on `type X = ...` aliases
- Specialized alias: non-generic alias used with type args
- Overload: no implementation, @final on @overload, @override on @overload, no matching overload
- Protocol: missing method/attribute (shallow check)
- TypedDict: wrong value type in dict literal
- Callable subtyping: arity + covariance/contravariance (when all types concrete)
- Tuple: length mismatch on annotated variable reassignment
- Literal: invalid Literal[] arguments
- Return type: function body returns wrong primitive type
- reveal_type: arity check

Inference-dependent (use the return type direct fix):
- Annotated assignment mismatch: `x: int = f()` where `f() -> str`
- assert_type: primitive mismatch on annotated variables
- float.numerator: attribute access error (with isinstance narrowing)

---

## Why Recall is Stuck at 9.8%

### Root cause: most expressions have type `Unknown`

The checker returns `Unknown` in **144 places** in `infer.rs`. Key ones:

1. **43 builtins are `Unknown`**: `zip`, `enumerate`, `sorted`, `reversed`, `next`, `iter`, `super`, `any`, `all`, `hash`, `repr`, `getattr`, etc. Every call to these returns `Unknown`.

2. **Classes with bases get Unknown constructor**: `class Foo(Bar): ...` → constructor is `Unknown` because we don't know Bar's `__init__`.

3. **Generic class subscripts return Unknown**: `MyClass[int]` in type annotations → `Unknown` (we don't substitute type params).

4. **assert_type is heavily guarded**: Only fires for annotated variables with primitive types. Skips calls, TypeVar-like names, non-annotated variables, Union/Record types.

5. **Overloaded function calls with Union args**: When an arg is `Union[int, str]`, the overload matching uses ANY-member semantics but the conformance suite expects ALL-member semantics.

### The 2 persistent false positives

Every time we relax assert_type guards, 2 FPs appear:
- `generics_syntax_scoping.py:67` — TypeVar `S` bound to wrong type from pollution
- `overloads_evaluation.py:235` — variadic function return inferred incorrectly

These block unlocking assert_type for non-annotated variables (~30-50 potential TP).

---

## What Needs to Be Done

### CHECKER_ROADMAP.md has the full plan. Summary:

| Phase | What | Est. TP gain | Status |
|---|---|---|---|
| 0 | Type system (Any, Never, Literal, etc.) | infra | ✅ done |
| 1 | Declaration pass | +5 | ✅ done |
| 2 | Bidirectional flow | +2 | ✅ done |
| 3 | Constraint solver | infra | ✅ done |
| 4 | Method resolution (builtins) | infra | ✅ done |
| 5 | Type narrowing (isinstance, is None) | +1 | ✅ done |
| **6** | **Assignability rewrite (variance, protocols)** | **+70** | ❌ |
| **7** | **Special forms (dataclass, enum, NamedTuple)** | **+70** | ❌ |
| **8** | **Import resolution + typeshed stubs** | **+130** | ❌ |
| **9** | **Full overload + callable edge cases** | **+120** | ❌ |
| **10** | **Advanced narrowing + edge cases** | **+120** | ❌ |

### The real blockers (not in order of the roadmap)

**Blocker A: 43 Unknown builtins** — Every `zip()`, `enumerate()`, `sorted()` call returns Unknown. Fix: give them proper types. Best approach: bundle minimal typeshed stubs for `builtins.pyi` and resolve them in the declaration pass. This alone could unlock ~100+ TP because downstream variables would have concrete types.

**Blocker B: assert_type guards too conservative** — assert_type only checks annotated variables with primitive types. With better inference (Blocker A solved), most variables would have concrete types, and the guard `!b.annotated` could be removed. The 2 persistent FPs need to be fixed first (ParamSpec/variadic TypeVar pollution).

**Blocker C: No variance checking** — Generics (238 missing errors!) need variance enforcement. `TypeVarDef.variance` exists but is always `Inferred`. Need to parse `covariant=True`/`contravariant=True` from TypeVar() calls, track per-class param variance, and check assignments.

**Blocker D: No dataclass/enum/NamedTuple synthesis** — 166 missing errors from these 3 categories. Need to synthesize `__init__` from field definitions, check constructor arity/types.

**Blocker E: Protocol signature comparison is shallow** — Currently only checks if methods/attributes EXIST, not if their SIGNATURES match. Need `Fun` type comparison for method compatibility.

### Recommended attack order for maximum TP/effort

1. **Typeshed stubs** (Blocker A) — bundle `builtins.pyi` minimal stubs → +100 TP
2. **Variance checking** (Blocker C) — parse variance from TypeVar, check assignments → +40 TP
3. **Dataclass synthesis** (Blocker D) — synthesize __init__ from fields → +30 TP
4. **Enum/NamedTuple** (Blocker D) — member tracking, constructor → +30 TP
5. **Protocol signatures** (Blocker E) — method signature comparison → +30 TP
6. **assert_type unblock** (Blocker B) — fix 2 FPs, remove guards → +30 TP
7. **Full overload resolution** — PEP 484 algorithm → +30 TP

---

## Key Invariant: Zero False Positives

**Every change must maintain 0 unexpected errors on all 146 conformance files.**

The strategy: when the checker is unsure about a type, return `Type::Unknown`. Unknown suppresses all downstream errors. Only emit errors when we are **confident** the type is wrong.

Before merging any change:
```bash
DX=target/release/dx-cli python3 scripts/conformance.py /tmp/typing-conformance/conformance/tests/
# Must show: Unexpected (false positives): 0
```

---

## Files to Focus On

| File | Lines | What |
|---|---|---|
| `crates/dx-check/src/infer.rs` | ~4300 | Main inference — check_assign, check_fundef, infer_call, infer_expr, infer_member, assert_type handling, narrowing |
| `crates/dx-check/src/assignable.rs` | ~300 | Subtyping — `is_assignable(value, target)`. Needs variance, protocol signatures |
| `crates/dx-check/src/declare.rs` | ~600 | Declaration pass — class/function collection. Needs typeshed integration |
| `crates/dx-check/src/solver.rs` | ~200 | Constraint solver — needs to handle bounded TypeVars |
| `crates/dx-check/src/unifier.rs` | ~250 | Unification — lenient for most types, strict for equal-arity Fun |
| `crates/dx-check/src/subst.rs` | ~400 | Substitution maps, frozen TypeVars, display_type |
| `crates/dx-ir/src/types.rs` | ~200 | Type enum, TypeVarDef, ClassInfo, MemberInfo |
| `crates/dx-check/src/env.rs` | ~120 | Scoped type environment with annotated/final flags |

---

## Quick Reference

### Adding a new check

1. Identify the pattern in a conformance test file
2. Find where in `infer.rs` the relevant statement/expression is processed
3. Add the check — emit `TypeError::other(msg, span)` or `TypeError::mismatch(expected, got, span)`
4. Errors go to `self.errors.push(e)` (collected, not propagated)
5. Build and run conformance — verify 0 new FP, count new TP

### Common patterns in infer.rs

```rust
// Emit error
self.errors.push(TypeError::other("message", span));
self.errors.push(TypeError::mismatch("expected", "got", span));

// Check assignability
if !assignable::is_assignable(&value_ty, &target_ty, &self.subst, &self.hierarchy) {
    self.errors.push(TypeError::mismatch(...));
}

// Resolve type (follow substitution chain)
let resolved = self.subst.resolve_type(&ty);

// Check if type is concrete (not Unknown/Var)
let is_concrete = !matches!(&resolved, Type::Unknown | Type::Var(_));

// Look up in class hierarchy
self.hierarchy.is_subclass("Child", "Parent")

// Check if class is Protocol/TypedDict
self.is_protocol(name)
self.hierarchy.is_subclass(name, "TypedDict")
```

### The conformance script

```python
# For each .py file:
# 1. Find lines with `# E` → expected error set
# 2. Run `dx check file.py` → actual error set (by line number)
# 3. unexpected = actual - expected
# 4. If no unexpected → file passes (lenient)
# 5. If no unexpected AND no missing → file passes (strict)
```

---

## Contact

The codebase is at `/home/frapas/dx-lang/dx-04/`. The full roadmap is in `CHECKER_ROADMAP.md`. The conformance plan with current metrics is in `CONFORMANCE_PLAN.md`.

Current metrics: **117 TP (9.8% recall), 0 FP, 146/146 lenient, 22/146 strict.**
