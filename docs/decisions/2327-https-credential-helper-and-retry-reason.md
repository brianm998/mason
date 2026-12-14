# 2327: https remotes suggest and verify the owner's credential helper; a retry keeps the CI reason

masond ignores the owner's git config (#2372), so an https project works only through the registration's `credential_helper`. Doctor used to suggest `osxkeychain` whatever the owner's git used, and nothing checked the helper produced a login.

- Doctor and the alert suggest the helper `git config --get-urlmatch credential.helper <url>` returns with the owner's own config (an empty reset entry ignored), falling back to `osxkeychain` only when there is none.
- Doctor, and masond at start, after `project reload` and when a project is registered, run `git credential fill` through the daemon's git config with prompts off. No username and password: doctor fails, masond raises `push-auth:<project>` naming the helper tried and the one suggested. The output is read for the two keys and dropped.
- Different helpers across https projects: a warning in doctor and an alert `credential-helper-conflict`. The daemon-owned config still carries the first helper; scoping per URL was not done, since two projects on one host would still conflict.
- A build records the owner's CI reason (new event `ReleaseCiOverrideRecorded`, after `ReleaseBuildCreated`; new `releases.ci_override` column). `retry` reuses it, `POST /releases/{id}/retry` and `mason release retry --ci-override` accept a new one, and `mason release show` prints it. A build with none retries as before; the gate's decisions are unchanged.
