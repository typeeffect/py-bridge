# Builtin Class Objects Migration

## Goal

Fix the semantic split between:

- class objects as values, like `int`, `str`, `User`
- constructor calls, like `int()`, `User()`

Today the checker mostly models class symbols as callables. That is sufficient for some constructor paths, but it breaks or destabilizes:

- `type[T]`
- protocol class objects
- `TypeForm`
- `issubclass` / `isinstance` reasoning
- `assert_type(..., type[T])`

The migration goal is:

- represent class objects primarily as `Type::TypeType(...)`
- keep constructor call semantics as a separate dispatch path
- preserve current test/conformance guarantees while migrating

## Invariants

These must remain true during the migration:

- `cargo test -p dx-parser`: all pass
- `cargo test -p dx-emit`: all pass
- `cargo test -p dx-cli`: all pass
- `cargo test -p dx-check`: only the 8 accepted failures
- `cargo build --release -p dx-cli`: pass
- conformance: `Unexpected (false positives): 0`

Operational rule:

- if a phase raises new false positives, rollback that phase and keep only infrastructure

## Scope

This is a checker/front-end semantic migration.

It should not force broad IR or emitter changes unless a later phase proves they are necessary.

The transpiler should stay mostly unaffected:

- emitting `int(...)` or `User(...)` does not depend on whether the checker models the symbol as `Fun` or `TypeType`
- the change is about semantic analysis, not code generation strategy

## Target Model

### 1. Class object value

Class objects should be representable as values:

- `int` -> `Type::TypeType(Type::Int)`
- `str` -> `Type::TypeType(Type::Str)`
- `User` -> `Type::TypeType(Type::Record { name: "User", ... })`

### 2. Constructor call semantics

Calling a class object should not depend on pretending it is a function type.

Instead:

- `TypeType(inner)` call target dispatches into constructor/class-object logic
- constructor semantics remain handled by the existing machinery:
  - `__call__`
  - `__new__`
  - `__init__`
  - metaclass handling

### 3. Builtins first

Builtin class objects should migrate before general user classes:

- `int`
- `str`
- `bool`
- `bytes`
- `tuple`
- `list`
- `dict`
- `set`
- `frozenset`
- `type`

Reason:

- these are the high-frequency class objects in conformance files
- they are the current blocker for `type[T]` and `TypeForm`

## Current Status

Already in place:

- call target classification exists in `dx-check`
- constructor dispatch is isolated from ordinary callable dispatch
- there is an internal `ClassObject` branch in call dispatch
- there is a safe contextual path for producing `TypeType(...)` for user-defined class symbols when the expected type is already a metatype

Not yet safe:

- turning on global `Type/type` semantics in annotations
- turning class symbols into metatypes globally

Why not safe:

- current builtin class symbols are still primarily modeled as callables
- this reopens false positives in:
  - `specialtypes_type.py`
  - `protocols_class_objects.py`
  - `typeforms_typeform.py`

## Rollout

### Phase 1: Builtin class object bindings

Introduce explicit metatype bindings for a small builtin subset:

- `int`
- `str`
- `bool`
- `bytes`

Requirements:

- their value-level representation is `TypeType(...)`
- constructor calls still route correctly through constructor dispatch

Canaries:

- `specialtypes_type.py`
- `typeforms_typeform.py`

### Phase 2: Constructor dispatch on `TypeType`

Teach call dispatch that `TypeType(Int)` and friends are valid constructor/class-object targets.

Requirements:

- `int()` remains valid
- `str()` remains valid
- `assert_type(get_type(), type[int])`-style cases do not produce FPs

### Phase 3: Broader builtin set

Add:

- `tuple`
- `list`
- `dict`
- `set`
- `frozenset`
- `type`

This is the phase most likely to move `specialtypes_type.py` and `typeforms_typeform.py`.

### Phase 4: User class symbols as metatypes

Once builtin class objects are stable:

- bind user-defined class symbols primarily as `TypeType(Record(...))`
- keep constructor calls working through the separate call-dispatch path

Canaries:

- `protocols_class_objects.py`
- `constructors_call_init.py`
- `constructors_call_new.py`
- `constructors_call_metaclass.py`

### Phase 5: Re-enable `Type/type` semantics

Only after phases 1-4 are stable:

- `Type[...]` / `type[...]` in annotations
- `assert_type(..., type[T])`
- broader metatype-aware assignability

## Risks

Main risk:

- reintroducing false positives by mixing “class object” and “constructor callable” semantics too early

Secondary risk:

- broadening semantic changes beyond the checker and creating unnecessary compiler/emitter churn

Mitigation:

- keep migration checker-local
- move one builtin family at a time
- validate canaries before full conformance

## Decision

Proceed with builtin class objects first.

Do not continue trying to unlock `type[T]` on top of the current “class symbol = callable” model.
