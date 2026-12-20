# 3124: a glob of the defining crate reaches only the crate root

Decision: in the semantic check, `use <crate>::*` makes a struct visible only if it is declared in
that crate's `lib.rs`/`main.rs`. Otherwise the site is "another struct" (no other glob) or
ambiguous (another glob may supply the name), and ambiguous is a warning.

Why: eight structs are named `Facts`; the bare crate-name match refused #3290 falsely twice.
Cost: a struct re-exported at the crate root is missed (a warning for named imports, nothing for globs).
