# 2399: release key override only for file://, no http, urgency only from the owner

Decision.
- `trusted_key(from_env, pinned, api)` honours `MASON_MINISIGN_PUBKEY` only when `release_api` is a
  `file://` URL (local test releases; the integration tests spawn the shipped binary, so a cargo
  feature would not do). For any other API it is ignored and the update log says so. A placeholder
  pin is an error, never "unsigned allowed".
- `scheme_of` refuses `http://`; `UpdateCfg` fails to load with an `http://` `release_api`, so
  `mason update --check` shows it. `scripts/install.sh` refuses an `http://` base URL and honours
  the override only with `file://`.
- An `Update-Urgent:` line in a commit message no longer makes an update urgent (the daemon's
  follower gap check and the planner's `Urgency`). Agent commits land in `running..target`, so any
  landed task could pick when the daemon takes itself over. Urgency comes from the owner (`mason
  task update-priority`, an urgent task, `mason update`) and the daemon's own facts. Owner-signed
  commits were not added: there is no owner commit-signing key to verify against. Supersedes that
  part of 0466 and 1048.
- release.yml: `check-secrets` reads only `secrets.X != ''` and runs no repository script; the
  minisign and .p12 usability checks run in the steps that use the keys; `macos-package` and
  `upload` use `environment: release`. ios-testflight.yml: `environment: testflight`, and the
  `ASC_*`/team id env sit on the steps that use them, not the job.

Owner action (not code): create the GitHub environments `release` and `testflight` with the owner as
required reviewer and move the signing secrets from repository secrets into them. Until then
`environment:` names an empty environment and the secrets still resolve from repository secrets.

Not verified: no workflow was run on GitHub; `scripts/tests/release_workflow.py` already failed two
checks at the base (the e2e `minisign -G -E` pattern), which this change did not touch. Protected
paths touched (owner approval): `crates/daemon/src/update.rs`, `.github/workflows/**`,
`scripts/install.sh`, `scripts/exit/s274.sh`.
