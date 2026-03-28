# DX / py-bridge Interop Architecture

## Purpose

This document explains how `py-bridge` relates to `typeeffect/dx`.

`py-bridge` exists so Python can be a first-class foreign ecosystem for `dx` without forcing Python semantics into the core `dx` compiler.

## Repository Roles

## `typeeffect/dx`

Owns:

- language syntax
- AST
- type system
- effect system
- native lowering
- runtime
- the user-facing Python boundary

That includes:

- `PyObj`
- `!py`
- `from py ... import ...`

## `typeeffect/py-bridge`

Owns:

- Python parsing
- Python semantic analysis
- Python checker logic
- `.pyi` handling
- wrapper-generation metadata
- migration tooling support

## Contract to `dx`

`py-bridge` should provide a small, structured interface that `dx` can consume.

Expected outputs:

- exported names
- callable signatures
- attribute metadata
- stub-derived type facts
- warnings for highly dynamic or unsupported Python surfaces

## Preferred Integration Strategy

Near-term:

- CLI or file-based metadata exchange
- machine-readable output

Longer-term:

- optional library embedding if it clearly reduces duplication without mixing semantics

## Strategic Rule

Python is first-class for users of `dx`.

Python is not the semantic center of the `dx` compiler.

That is why this repository remains separate.
