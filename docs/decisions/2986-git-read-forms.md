# 2986: git_read accepts quoted patterns, flags and several paths

Decision: widen `git_read` parsing to the forms agents use first, with an allow-list of flags
and `--format=` values rather than passing options through. Refusals name the one form that
applies. Alternative rejected: passing unknown flags to git, which would admit `--output`,
`--ext-diff` and pager options.
