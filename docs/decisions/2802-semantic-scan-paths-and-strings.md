# 2802: the base-conflict scan reads paths and strings

The landing check for code the change breaks on the base (`scan_literals`, #2926) took
`-> a::b::S {` for a literal, and `format!("S {x}")` too. Task #2952 failed five rounds on it.

- `strip_path` drops a trailing path (`a::b::`, `a::Map<K, V>::`) before the `->`, `>` and keyword
  tests. `a::b::S { f: 1 }` is still a site.
- `blank_strings` blanks the inside of plain, byte and raw strings (across lines); char literals
  such as `'"'` are left alone.
- The send-back stop is the base's `repeated_semantic` (#3050); `unchanged_repeat` is a pure helper
  with the same rule (same head, same findings).
- `crates/landing` and `landing.rs` are protected paths: owner approval needed.
- No exit script: cargo tests prove the change (`semantic_overlap`).
