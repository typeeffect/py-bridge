# Real-World DX Error Patterns

Source run:
- Fair corpus: `/tmp/realworld-report-github-fair2/report.json`
- Corpus config: `scripts/compare_real_world.github_corpus_fair.json`
- Repos: `pydantic`, `httpx`, `rich`, `typer`, `fastapi`, `urllib3`

Total `dx` errors in fair run: `3076`

## Top 20 Exact DX Patterns

| # | Count | Pattern |
| --- | ---: | --- |
| 1 | 648 | `annotation refers to a local name that is not a legal type expression` |
| 2 | 471 | `invalid forward reference type expression` |
| 3 | 239 | `forward reference requires quotes in this annotation context` |
| 4 | 150 | `undefined variable: r` |
| 5 | 54 | `invalid type expression` |
| 6 | 51 | `invalid type expression for cast` |
| 7 | 26 | `type mismatch: expected ??, got bool` |
| 8 | 22 | `type mismatch: expected str, got bool` |
| 9 | 22 | `type mismatch: expected bool, got str` |
| 10 | 19 | `undefined variable: ConsoleOptions` |
| 11 | 19 | `arity mismatch: expected 2 arguments, got 8` |
| 12 | 19 | `undefined variable: rf` |
| 13 | 18 | `type mismatch: expected str?, got bool` |
| 14 | 15 | `undefined variable: response` |
| 15 | 13 | `type mismatch: expected list[?], got bool` |
| 16 | 13 | `call does not match callable signature` |
| 17 | 13 | `undefined variable: PydanticUserError` |
| 18 | 12 | `type mismatch: expected None, got int` |
| 19 | 12 | `undefined variable: request_context` |
| 20 | 11 | `undefined variable: k` |

## Error Families

| Family | Count | Share | Notes |
| --- | ---: | ---: | --- |
| `undefined_variable` | 1063 | 34.6% | Often secondary fallout after type expression or import resolution failure |
| `annotation_local_name_not_legal_type_expr` | 648 | 21.1% | Local aliases and imported type names rejected in annotation contexts |
| `invalid_forward_ref_type_expr` | 471 | 15.3% | Forward-ref parser/lowering rejects valid modern syntax |
| `type_mismatch` | 259 | 8.4% | Mixed bag; some are likely downstream from broken type expressions |
| `forward_ref_requires_quotes` | 239 | 7.8% | Old quoting rule leaking into PEP 563/649-style code |
| `other` | 160 | 5.2% | Smaller tail, including a few real semantic misses |
| `invalid_type_expr` | 54 | 1.8% | General type-expression lowering gaps |
| `invalid_cast_type_expr` | 51 | 1.7% | `cast(...)` target parsing/lowering gaps |
| `non_generic_parameterized` | 50 | 1.6% | Generic alias/special form classification errors |
| `arity_mismatch` | 33 | 1.1% | Mostly callable/constructor handling regressions |

Top 5 families account for `2680 / 3076 = 87.1%` of all `dx` errors in the fair run.

## Repo Hotspots

| Repo | Top Families |
| --- | --- |
| `pydantic` | forward refs, local type expressions, undefined variables |
| `rich` | local type expressions, forward refs, undefined variables |
| `httpx` | local type expressions, undefined variables, quote-required forward refs |
| `urllib3` | local type expressions, undefined variables, type mismatches |
| `fastapi` | invalid type expressions, undefined variables |
| `typer` | invalid type expressions, undefined variables, `Annotated` handling |

## Representative Examples

- Local type expression rejection: `/tmp/realworld-repos/fastapi/fastapi/sse.py:98:9`
- Invalid forward ref expression: `/tmp/realworld-repos/fastapi/fastapi/_compat/v2.py:425:17`
- Quote-required forward ref: `/tmp/realworld-repos/fastapi/fastapi/openapi/models.py:64:12`
- Invalid type expression: `/tmp/realworld-repos/fastapi/fastapi/applications.py:484:13`
- Invalid cast target: `/tmp/realworld-repos/fastapi/fastapi/dependencies/utils.py:629:35`
- `Annotated` arity bug: `/tmp/realworld-repos/typer/typer/params.py:266:21`

## Root-Cause Reading

The raw counts overstate the number of independent bugs. The benchmark is dominated by a few structural gaps:

1. Annotation evaluation is too restrictive.
   - Valid names, aliases, imports, and local symbols are often rejected before semantic checking begins.
2. Forward-reference support is incomplete.
   - The checker still behaves as if many modern forward refs must be quoted explicitly.
3. Type-expression lowering is brittle.
   - `cast`, `Annotated`, parameterized aliases, and some generic forms fail early.
4. Binder fallout inflates the tail.
   - Once annotation/type parsing fails, the checker emits many `undefined variable` and secondary mismatch errors.

This means the best path is not to attack `undefined variable` first. A large part of that tail should collapse automatically once annotation and forward-ref handling improve.

## Roadmap By Impact

### Phase 1: Annotation Name Resolution

Target families:
- `annotation_local_name_not_legal_type_expr`
- part of `undefined_variable`

Why first:
- Highest high-confidence structural bug.
- Dominates `httpx`, `rich`, `urllib3`, and a chunk of `pydantic`.

Expected impact:
- Directly addresses up to `648` errors.
- Likely removes additional secondary `undefined variable` fallout.

Likely work areas:
- annotation evaluator in `infer` / type-expression parser
- imported type names in annotations
- local aliases and module-level type alias visibility
- package-qualified names inside annotations

### Phase 2: Modern Forward References

Target families:
- `invalid_forward_ref_type_expr`
- `forward_ref_requires_quotes`

Why second:
- Together they are `710` errors, concentrated in `pydantic` and `rich`.
- This is the cleanest single cluster after name resolution.

Expected impact:
- Directly addresses `23.1%` of the full fair-run error set.

Likely work areas:
- string-literal and non-string forward-ref normalization
- annotation parsing under postponed evaluation
- alias expansion when the referent is declared later

### Phase 3: General Type-Expression Lowering

Target families:
- `invalid_type_expr`
- `invalid_cast_type_expr`
- `non_generic_parameterized`
- `annotated_min_arity`

Why third:
- Smaller in count, but highly leveraged in `fastapi`, `typer`, and `pydantic`.

Expected impact:
- Directly addresses `159` errors.
- Also reduces secondary type mismatches.

Likely work areas:
- `Annotated[...]`
- `cast(T, x)` target parsing
- special forms vs ordinary generics
- generic alias classification

### Phase 4: De-cascade Undefined Variables

Target families:
- remaining `undefined_variable`

Why fourth:
- `1063` is the biggest family by count, but much of it is likely downstream.
- Fixing it first would burn time on symptoms.

Expected impact:
- After phases 1-3, rerun benchmark and remeasure the residual.
- Only then split into:
  - real import graph failures
  - binder scope bugs
  - comprehension/lambda/local binding issues

### Phase 5: Semantic Tail

Target families:
- `type_mismatch`
- `arity_mismatch`
- `call_signature_mismatch`
- `attribute_access_failure`

Why last:
- This is where the remaining real typing semantics live.
- It is a smaller, cleaner tail once parser/lowering issues are removed.

## Suggested Execution Order

1. Fix annotation name resolution and rerun `httpx`, `urllib3`, `rich`.
2. Fix forward refs and rerun `pydantic`, `rich`, `fastapi`.
3. Fix `Annotated` / `cast` / generic type-expression handling and rerun `fastapi`, `typer`.
4. Recompute the pattern histogram from the fair corpus.
5. Only then triage the residual `undefined_variable` and true semantic mismatches.

## Success Criteria

The next real-world checkpoint should not be based on total-error count alone.
Track all of:

- total `dx` errors on fair corpus
- top 10 family histogram
- repo-level deltas for `httpx`, `pydantic`, `rich`
- whether `undefined_variable` drops as a consequence of earlier fixes
- runtime on the fair corpus
