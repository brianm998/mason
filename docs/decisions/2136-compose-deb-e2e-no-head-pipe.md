# 2136: no pipes into head in pipefail steps

Decision: in workflow steps running under `set -o pipefail`, write a listing to a file and
`head` the file instead of piping a producer into `head`.

Alternatives rejected: `|| true` (hides real failures); `set +o pipefail` (weakens the gate).
