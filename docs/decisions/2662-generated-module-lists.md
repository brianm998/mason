# 2662: resolve generated module lists by file existence

Context: #2418 replaces hand-kept `mod` lists with generated ones; `sorted_union` and
`keeps_added` cannot merge that with a task adding a `mod` line.

Decision: `generated_lists` resolver takes the generated side's text when the other side's
changes are only plain `mod` lines whose files exist (added) or are gone (removed). It never
drops a module whose file is missing; otherwise the file stays conflicted. Protected files
(`crates/landing/**`, `.mason/landing.toml`) need the owner's approval.
