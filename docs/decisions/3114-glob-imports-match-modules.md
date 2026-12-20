# 3114: glob imports match modules, not crates

Decision: in the semantic literal check a glob import matches a changed struct only when its
segment is the defining module, or is the crate root and the root re-exports that module.
Why: `use mason_core::*;` does not import `mason_core::project_health::Facts` unless re-exported;
matching by crate reported a different `Facts` and blocked landing. An unresolved glob stays a
warning, and an unresolved bare name is still reported.
