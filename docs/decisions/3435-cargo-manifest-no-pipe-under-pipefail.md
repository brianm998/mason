# 3435: cargo-only.sh feeds `grep -q` by here-string, not by pipe

Date: 2026-12-22. Task #3727.

Under `set -o pipefail`, `printf ... | grep -q` fails when grep finds its match and exits before
printf has written everything. In `covered_by_run` that turned covered rows red, and could count a
failed test as not failed. A here-string has no writer process to kill. Dropping `pipefail` for the
whole script was the other way and would hide real failures elsewhere in it.
