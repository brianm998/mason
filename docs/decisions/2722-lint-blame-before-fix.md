# 2722: a lint red's sole author is parked before the fix rung

Status: accepted (verdict order in landing.rs, a protected file; needs the owner's approval).

Exact authorship evidence (one member alone touches every file the lint names) settles a red
before a repair is tried, as blame-by-author does for tests. A ten-minute fix attempt was wasted
in batch #1626. Compile errors and shared files still go to fix first.
