# 2424: Decision cards say who acts

Context: an option such as "open an owner session and do the runs by hand" did not say whether MASON or
the owner does it, and picking it left the task Failed with nothing to continue it.

Decision: `who` is set by the daemon from `owner_steps` and the action names: `mason` with neither
steps nor `open_session`; `both` when owner work comes with a ticket, `land_now`, `wait_for`, `repair`,
`unblock` or `release_holder`; else `owner`. (Taking "both whenever owner work" literally would make
`owner` unreachable.) Owner work must hold a task move and start its label with "You ". Triage and the
clock never take such an option. Hand steps (empty `run`) are accepted in diagnosis options.

Trust: contract.rs, triageguard.rs and the new exit script s2649.sh are guards or exit tests and need
the owner's approval. attention.rs was only edited to pass `who` to the triage check.
