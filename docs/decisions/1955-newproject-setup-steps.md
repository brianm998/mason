# 1955: setup steps with checks belong to the New Project session

Decision: the steps of a New Project session live with the session (`newproject_step_versions`, `newproject_step_states`), not on a decision card, and the owner writes about them in the same chat.

- A step may carry `url` (a page to open; `run` may then be empty) and `check`. Both are optional, so every card step parses and stores as before.
- A check is one of a closed list, each read-only and run by the daemon: `file:` (a regular file under the config directory, mode 0600 or stricter, metadata only), `env:` (masond's environment), `host_token:` (the host's `whoami`; scopes only when the host reports them), `tool:` (a machine's inventory) and `remote:` (`git ls-remote`). Result: ok, failed with words, or can't verify, which the owner may tick by hand. Nothing the agent or owner wrote is ever executed.
- Ticks are keyed by a hash of the step, so a revision keeps the ticks of steps it did not change.
- Create answers 409 `steps_pending` until every step with a check is passed or skipped.
- Argument validation stays in `card::parse_steps`, so `contract.rs` (protected) is unchanged. Consequence: `revise_steps` still requires an `option` number, which the prompt tells the agent to give as 1 and which is not used here.

Not verified: no build or test ran on this Mac. `tool:` always answers can't-verify until the machine inventory (#2114) lands. The "configured env file" for `env:` does not exist in the daemon, so only masond's own environment is read.
