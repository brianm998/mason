# 2364: Fix the stale test, keep the guard

Status: accepted.

The local-config vetting refuses code-running keys such as `diff.<name>.textconv`. The test now
keeps them out of the success path and asserts the refusal separately. Rejected: weakening
`vet_local_config`.
