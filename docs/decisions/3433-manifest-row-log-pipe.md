# 3433: cargo log names are matched without a pipe

**Context.** `covered_by_run` in `scripts/cargo-only.sh` matched each filter with
`printf '%s\n' "$names" | grep -qF` under `set -o pipefail`. `grep -q` exits at its first match, so
on a log larger than the pipe buffer `printf` got SIGPIPE and a present name read as absent. CI run
50953414719 showed `printf: Broken pipe` before manifest rows that failed with "matched no passing
test", although the run's test-names artifacts listed those tests as `ok`.

**Decision.** Match with `case`, as `answer` and `run_group` already do. The rule is unchanged: a
substring of a passing name, and of no failed or ignored name.

**Rejected.** Dropping `pipefail` (hides other failures); `grep` without `-q` (works only while
every caller remembers why).
