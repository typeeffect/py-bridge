# dx Type Checker — SOTA Roadmap to 95% Recall

## Current State (2026-03-17)
- **Lenient**: 146/146 (100%) — zero false positives
- **Recall**: 78/1200 (6.5%)
- **Strict**: 21/146 (14.4%)

## Target: 95% recall (~1140/1200 TP) — second worldwide after Pyright

---

## Architecture Overview

### Two-Pass Design
- **Pass 1 (declare.rs)**: Walk AST, collect all classes/functions/aliases/TypeVars. Build ClassStore, MRO, SymbolTable. Resolve forward references.
- **Pass 2 (infer.rs)**: Type check with full knowledge. Bidirectional flow, constraint solver, type narrowing.

### Key Principles
1. **Zero false positives invariant** — when unsure, return Unknown (suppresses errors)
2. **Additive phases** — each phase adds TP without breaking previous ones
3. **Fallback strategy** — new code paths fall back to current behavior when uncertain

---

## Phase 0: Type System Extension (baseline → 6.5%)
**Effort: 2-3 days | Files: types.rs, lib.rs**

Add to `Type` enum:
```rust
Any,                          // distinct from Unknown
Never,                        // bottom type
Literal(LiteralValue),        // Literal[1], Literal["foo"]
LiteralString,                // typing.LiteralString
Set(Box<Type>),               // set[T]
FrozenSet(Box<Type>),         // frozenset[T]
TypeType(Box<Type>),          // Type[X] / type[X]
TupleVar(Box<Type>),          // tuple[int, ...]
Instance { class_id, type_args },  // class instance with resolved type args
Callable { params: Vec<CallableParam>, ret },  // named params, defaults, *args, **kwargs
```

New structs:
```rust
TypeVarDef { id, name, kind, upper_bound, constraints, variance, default }
ClassInfo { id, name, type_params, bases, fields, methods, mro, is_protocol, ... }
ClassStore { classes: HashMap<ClassId, ClassInfo> }
CallableParam { name, ty, kind, has_default }
MemberInfo { ty, is_classvar, is_final, is_property, is_static, is_classmethod }
LiteralValue { Int(i64), Str(String), Bool(bool), Bytes(Vec<u8>), None }
```

No recall change — infrastructure only.

---

## Phase 1: Declaration Pass + Forward References (→ ~11%)
**Effort: 4-5 days | Files: NEW declare.rs, infer.rs, class_store.rs**

- Walk entire AST top-down before type checking
- Collect: class definitions (name, bases, type params, fields, methods), function signatures, TypeVar registrations, imports, type aliases
- Build ClassStore with MRO (C3 linearization)
- Resolve all type annotations against ClassStore
- Forward references work: `def f() -> Foo` resolves even if Foo defined later
- Wire into infer.rs: `Checker` receives pre-built ClassStore

**Expected gains (+50 TP):** Forward reference tests, class-related tests, all annotations resolve to real types instead of Unknown.

---

## Phase 2: Bidirectional Flow + Expected Type (→ ~22%)
**Effort: 3-4 days | Files: infer.rs (major)**

Add `expected: Option<&Type>` to `infer_expr`:
```rust
fn infer_expr(&mut self, expr: &Expr, expected: Option<&Type>) -> Result<Type, TypeError>
```

Expected type flows into:
- **List/Dict/Set literals**: `x: list[int] = [1, 2, 3]` — each element checked against `int`
- **Lambda**: `f: Callable[[int], str] = lambda x: ...` — x gets type `int`
- **Ternary**: both branches checked against expected
- **Call return**: expected constrains TypeVar solving
- **Dict literals for TypedDict**: expected type validates keys/values

Set expected in:
- `check_assign` annotated path → pass annotation type
- `return expr` in function with return annotation → pass return type
- Function argument → pass declared param type

**Expected gains (+130 TP):** Collection literal typing, lambda inference, many assert_type checks, TypedDict literal checking.

---

## Phase 3: Constraint Solver for Generics (→ ~36%)
**Effort: 5-7 days | Files: NEW solver.rs, infer.rs**

Replace unification for generic calls with directional constraint solver:

```rust
struct ConstraintSolver {
    bounds: HashMap<TypeVarId, TypeVarBounds>,
}
struct TypeVarBounds {
    upper: Vec<Type>,    // T <: all these
    lower: Vec<Type>,    // all these <: T
    def: TypeVarDef,
}
```

For call `first(seq_int)` where `first: (Sequence[T]) -> T`:
1. Fresh `T'`
2. Constraint: `int <: T'` (from covariant Sequence)
3. Solve: `T' = int`
4. Return: `int`

Handles:
- `TypeVar('T', bound=X)` — upper bound constraint
- `TypeVar('T', int, str)` — constrained TypeVar (must be exactly one)
- Covariant/contravariant propagation through container types
- Per-call fresh instantiation (replaces frozen TypeVar approach)

**Expected gains (+170 TP):** generics_basic, generics_upper_bound, generics_scoping, generics_variance, generics_defaults, plus many indirect gains from correct return type inference.

---

## Phase 4: Method Resolution on Known Types (→ ~47%)
**Effort: 4-5 days | Files: infer.rs (infer_member), class_store.rs**

- Resolve method calls via ClassStore MRO: `obj.method()` looks up method in class hierarchy
- Builtin type methods: `str.format()`, `list.append()`, `dict.keys()`, `dict.items()`, `int.bit_length()`
- `self` parameter gets the class instance type
- `@property` access returns property return type
- `@classmethod` first param is `type[Self]`
- `@staticmethod` has no implicit first param
- Constructor resolution: `__init__` + `__new__` with proper MRO

**Expected gains (+130 TP):** Constructor tests, method annotation tests, protocol method signature tests.

---

## Phase 5: Type Narrowing (→ ~53%)
**Effort: 3-4 days | Files: NEW narrowing.rs, infer.rs**

- `isinstance(x, int)` → narrows x to int in true branch
- `x is None` → narrows to None / removes None from Union
- `x is not None` → removes None
- Truthiness: `if x:` narrows Optional[T] to T
- `type(x) is T` → narrows to T
- Match/case class pattern narrowing
- `TypeGuard[T]` and `TypeIs[T]` user-defined guards

**Expected gains (+70 TP):** narrowing tests, plus many tests that use isinstance/None guards in control flow.

---

## Phase 6: Assignability Rewrite (→ ~58%)
**Effort: 3-4 days | Files: assignable.rs (major rewrite)**

Full variance-aware subtype checking:
- Covariant: `Sequence[int] <: Sequence[float]` (int <: float)
- Contravariant: `Callable[[float], R] <: Callable[[int], R]` (float >: int)
- Invariant: `list[int]` NOT subtype of `list[float]`

Protocol structural subtyping with method signature comparison:
- Not just "has method X" but "method X has compatible signature"
- Property vs method distinction
- ClassVar vs instance variable

TypedDict compatibility:
- Required/NotRequired field tracking
- ReadOnly fields
- Structural width subtyping (TD with more fields <: TD with fewer)

Callable subtyping:
- Named params, *args, **kwargs
- Positional-only (`/`) and keyword-only (`*`)
- Default parameter handling

**Expected gains (+70 TP):** Variance tests, protocol subtyping tests, TypedDict compatibility tests, callable subtyping tests.

---

## Phase 7: Special Forms + Edge Cases (→ ~64%)
**Effort: 5-7 days | Files: various**

- `@dataclass` decorator → synthesize `__init__`, `__eq__`, `__hash__`, field types, frozen/order/slots
- Enum support: member tracking, value types, functional syntax, auto()
- NamedTuple: constructor synthesis, field types, tuple compatibility
- Proper `assert_type` checking with full type knowledge
- `reveal_type` diagnostics
- NewType support
- `@final` complete (decorator on method with @overload, Protocol inheritance)
- `@override` with full MRO method lookup

**Expected gains (+70 TP):** dataclass tests, enum tests, namedtuple tests, directive tests.

---

## Phase 8: Import Resolution + Typeshed (→ ~75%)
**Effort: 7-10 days | Files: NEW resolver.rs, stubs/**

- Bundle minimal typeshed stubs (~20 .pyi files): typing, builtins, collections.abc, dataclasses, enum, abc, functools, contextlib
- Extend pyi_parser.rs for full stub syntax: @overload grouping, Generic bases, ClassVar, Protocol
- Import resolver: `from typing import X` → look up in bundled stubs
- Builtins get real types: `len: (Sized) -> int`, `sorted: (Iterable[T]) -> list[T]`, etc.
- `include_str!()` embedding — zero external dependencies

**Expected gains (+130 TP):** All tests that import from typing/stdlib now resolve correctly. Builtin function calls get proper type checking.

---

## Phase 9: Full Overload + Callable Edge Cases (→ ~85%)
**Effort: 5-7 days | Files: infer.rs, solver.rs**

- PEP 484 overload algorithm: filter by arity (with defaults) → filter by type → pick best match
- `*args: T` and `**kwargs: T` in signatures
- Positional-only `/` and keyword-only `*` in Callable subtyping
- ParamSpec `Concatenate[int, P]` composition
- Overload decorator consistency (@staticmethod/@classmethod must match)
- `__init__` / `__new__` resolution for constructors
- Return type overload narrowing (different overloads return different types)

**Expected gains (+120 TP):** Overload evaluation tests, callable annotation tests, constructor tests.

---

## Phase 10: Advanced Narrowing + Final Edge Cases (→ ~95%)
**Effort: 10-15 days | Files: narrowing.rs, infer.rs, assignable.rs**

### Type Narrowing Advanced
- `isinstance(x, (int, str))` → Union[int, str]
- Nested isinstance in elif chains
- `TypeGuard[T]` / `TypeIs[T]` user-defined type guards
- Match/case with class patterns, value patterns, OR patterns
- Assignment narrowing: `x = value` narrows x's type in subsequent code
- Assert narrowing: `assert isinstance(x, int)` narrows in following code

### Recursive Types
- `Json = Union[str, int, list["Json"], dict[str, "Json"]]`
- Cycle detection and fixpoint computation

### TypeVarTuple Complete
- `*Ts` unpacking in Tuple, Callable, Generic
- TypeVarTuple specialization and concatenation

### Self Type
- `typing.Self` in methods, Protocol methods, return types
- Proper covariant Self handling in subclasses

### Remaining Special Cases
- `@deprecated` propagation through imports
- `ClassVar` in Protocol conformance checks
- `ReadOnly` TypedDict fields (PEP 705)
- `TypeForm` (PEP 747)
- Enum `auto()`, functional syntax, member/nonmember decorators
- `@override` with full method signature comparison across MRO
- `Final` in all remaining contexts (class body, descriptors)

**Expected gains (+120 TP):** All remaining edge cases and advanced features.

---

## Timeline Summary

```
Week 1-2:   Phase 0+1 (infrastructure + declaration pass)     →  11%
Week 3:     Phase 2 (bidirectional flow)                       →  22%
Week 4-5:   Phase 3 (constraint solver)                        →  36%
Week 5-6:   Phase 4 (method resolution)                        →  47%
Week 7:     Phase 5 (type narrowing)                           →  53%
Week 7-8:   Phase 6 (assignability rewrite)                    →  58%
Week 8-9:   Phase 7 (special forms)                            →  64%
Week 10-11: Phase 8 (import resolution + typeshed)             →  75%
Week 11-12: Phase 9 (overload + callable)                      →  85%
Week 13-15: Phase 10 (advanced narrowing + edge cases)         →  95%
```

**Total: ~15 weeks / ~67 working days**

### Milestones
- **Week 3**: Surpass ty (53.2%) — bidirectional flow alone gets us there
- **Week 5**: Surpass mypy (58.3%) — with constraint solver
- **Week 8**: Surpass Pyrefly (87.8%) — with method resolution + narrowing + assignability
- **Week 12**: Approach Pyright (97.8%) — with import resolution + full overloads
- **Week 15**: 95% — second worldwide

---

## Files to Create
| File | Phase | Purpose |
|------|-------|---------|
| `declare.rs` | 1 | Declaration pass — collect classes, functions, aliases |
| `class_store.rs` | 1 | ClassInfo, ClassStore, MRO computation |
| `solver.rs` | 3 | Constraint solver with upper/lower bounds |
| `narrowing.rs` | 5 | Type narrowing for control flow |
| `resolver.rs` | 8 | Import resolution |
| `stubs/*.pyi` | 8 | Bundled typeshed stubs |

## Files to Modify
| File | Phases | Changes |
|------|--------|---------|
| `types.rs` | 0,1 | Add Any, Never, Literal, Instance, Callable, TypeVarDef |
| `infer.rs` | 1-7 | Bidirectional flow, constraint solver integration, method resolution |
| `assignable.rs` | 6 | Full variance-aware subtyping rewrite |
| `unifier.rs` | 0,3 | Handle new type variants, integrate with solver |
| `subst.rs` | 0 | Handle new type variants in resolve/display |
| `env.rs` | 1 | ClassStore integration, enhanced scoping |
| `lib.rs` | 0-8 | New module declarations |
| `pyi_parser.rs` | 8 | Extended stub parsing |

---

## Risk Mitigation
1. **Each phase is independently testable** — run conformance after each
2. **Fallback to Unknown** — new code returns Unknown when uncertain → 0 FP
3. **No big-bang rewrite** — existing code keeps working, new code is additive
4. **Unit tests per module** — solver.rs, declare.rs, narrowing.rs each have their own tests
