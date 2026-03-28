# generics_self_attributes.py

Stato:
- aperto
- canary: `0/2`
- missing:
  - `L26 xs = OrdinalLinkedList(value=1, next=LinkedList[int](value=2))`
  - `L32 xs.next = LinkedList[int](value=3, next=None)`

Ipotesi:
- il checker non sta mantenendo abbastanza vincoli sul `Self`-like attribute type tra classe base e sottoclasse;
- probabile combinazione di:
  - field typing su classe generica;
  - assegnazione/reassignment;
  - specializzazione nominale.

Tentativi fatti:
- nessun fix utile tenuto ancora

File probabili:
- `crates/dx-check/src/infer/classdef.rs`
- `crates/dx-check/src/infer/stmt_assign.rs`
- `crates/dx-check/src/infer/expr_core.rs`

Prossima mossa:
- costruire un repro minimo senza il resto del file;
- verificare il tipo effettivo di `next` nella classe base e nella sottoclasse.
