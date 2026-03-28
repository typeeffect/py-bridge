# literals_literalstring.py

Stato:
- aperto
- canary: `6/9`
- missing:
  - `L74 x4: LiteralString = b\"test\"`
  - `L133 x_error: Container[LiteralString] = Container(s)`
  - `L170 x1: list[str] = val`

Tentativi fatti:
- esisteva una tranche `LiteralString` non validata che e stata ritirata;
- il repo e stato ripulito da quella pista.

Osservazioni:
- questo cluster e sensibile ai FP;
- non va toccato in modo generico senza un canary stretto.

File probabili:
- `crates/dx-check/src/infer/literals.rs`
- `crates/dx-check/src/infer/type_resolution.rs`
- `crates/dx-check/src/infer/stmt_assign.rs`

Da non fare:
- broadening naive di `LiteralString` come fosse `str`.

Prossima mossa:
- trattare separatamente:
  - bytes vs `LiteralString`;
  - generic container variance;
  - propagation in list assignment.
