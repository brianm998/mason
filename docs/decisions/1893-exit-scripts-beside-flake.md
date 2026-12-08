# 1893: exit-scripts-beside flake

Decision: make the test self-describing and remove its default 30 s `env_retry`, and leave
`suites.rs` (protected) alone. The suspected races (exit_beside/run_exit_beside lease wait versus
run_beside's stop flag; `proven()` skipping the test-step run) are unconfirmed; a failing run's
mark file and `describe_task` output decide. See s2118.
