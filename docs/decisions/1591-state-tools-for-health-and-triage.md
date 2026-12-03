# 1591: Health and triage sessions get the state tools

Decision: sessions of kinds whose tool list holds the state tools are built through
`statetools::read_only_contract`, which attaches the read-only hook. Why: the hook was attached
only in the step path, so health and triage answered "MASON cannot read its state" and asked the
owner. The tools only read; nothing writes.
