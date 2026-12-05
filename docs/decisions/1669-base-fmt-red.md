# 1669: the fmt gate stays strict

Decision: `cargo fmt --all --check` remains a hard lint gate. A red base from
unformatted code is fixed by running rustfmt; tasks are not excused for it and
the gate is not quarantined or weakened.
