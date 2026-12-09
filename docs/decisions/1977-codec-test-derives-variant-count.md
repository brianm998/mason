# 1977: derive the EventKind variant set from source

Chose reading event.rs via `include_str!` over strum (not a dependency) and over
an index-returning match (cannot enumerate a match's results). The exhaustive
match still forces an arm per variant at compile time. Stricter than before: a
variant without a sample fails by name.
