# 2802: the base-conflict scan reads paths and strings

The landing check for code the change breaks on the base (`scan_literals`, #2926) took
`-> a::b::S {` for a literal, and `format!("S {x}")` too. Task #2952 failed five rounds on it.

- `strip_path` drops a trailing path (`a::b::`, `a::Map<K, V>::`) before the `->`, `>` and keyword
  tests. `a::b::S { f: 1 }` is still a site.
- `blank_strings` blanks the inside of plain, byte and raw strings (across lines); char literals
  such as `'"'` are left alone.
- The landing queue keeps the head and findings of the last base-conflict verdict per task
  (`semantic_sent`). The same head with the same findings fails the task at once
  (`unchanged_repeat`). A daemon restart clears the map, so the stop holds within one run.
- `crates/landing` and `landing.rs` are protected paths: owner approval needed.
- No exit script: cargo tests prove the change (`semantic_overlap`).
