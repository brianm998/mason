# 2709: generated module roots resolve and audit cleanly

Decision: a `sorted_lines` file replaced by a generated root is a whole-file change. The
planner lands such a task alone and keeps tasks touching one list file apart; the resolver and
the dropped-line audit accept the retired `mod x;` lines when the module files exist and the
root is generated.

A root is generated when it includes `OUT_DIR` output or calls a macro named `*mods` or
`*modules`. Anything looser would let a hand-written root hide a real dropped line.
