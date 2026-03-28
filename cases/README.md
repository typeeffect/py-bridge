# Case Tracking

Baseline corrente:
- recall: `1057 / 1105` (`95.7%`)
- lenient: `146 / 146`
- strict: `132 / 146`
- false positives: `0`

Scopo:
- tenere memoria dei tentativi utili e di quelli da non ripetere;
- lavorare per canary/case, con cronologia locale;
- evitare broadening globali che riaprono FP.

Case attivi:
- [01_overloads_consistency.md](./01_overloads_consistency.md)
- [02_generics_defaults.md](./02_generics_defaults.md)
- [03_directives_assert_type.md](./03_directives_assert_type.md)
- [04_specialtypes_never.md](./04_specialtypes_never.md)
- [05_generics_typevartuple_basic.md](./05_generics_typevartuple_basic.md)
- [06_generics_self_attributes.md](./06_generics_self_attributes.md)
- [07_generics_self_protocols.md](./07_generics_self_protocols.md)
- [08_generics_basic.md](./08_generics_basic.md)
- [09_literals_literalstring.md](./09_literals_literalstring.md)
- [10_aliases_recursive.md](./10_aliases_recursive.md)

Regola pratica:
- se un tentativo non produce TP netti o riapre FP, va registrato qui e ritirato;
- se un fix entra, annotare file toccati e delta misurato;
- non riprovare la stessa broad patch senza un nuovo vincolo che la renda piu stretta.
