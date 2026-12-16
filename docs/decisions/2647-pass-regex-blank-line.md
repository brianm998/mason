# 2647: a pass_regex must match a result line

A regex suite counts each pass_regex match as a case. A pattern that matches "" counts blank lines,
or nothing on a clean run (windows-check, #2648). Definition validation refuses it for
`min_tests >= 1`. `lint` gets an explicit `lint clean` result line. Trust files changed
(validate.rs, testing parse.rs, .mason/mason.toml) with owner approval of 2026-12-15.
