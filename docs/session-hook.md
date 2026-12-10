# The session hook: `mason hook bash`

Interactive Claude Code sessions in a registered project (ones MASON did not start) register one
Bash `PreToolUse` hook in `.claude/settings.json`:

```json
{"hooks": {"PreToolUse": [{"matcher": "Bash",
  "hooks": [{"type": "command", "command": "\"$HOME/.config/mason/bin/mason\" hook bash"}]}]}}
```

It finds the project from `CLAUDE_PROJECT_DIR` (else the hook input's `cwd`, or the git common
directory of a worktree) and answers for each command:

- A **test run** (`cargo test`, `cargo nextest run`, `swift test`, `xcodebuild test`, `gradle test`,
  `pytest`) is rewritten to `mason run --needs test-suite`; any other **build** (`cargo build`,
  `make`, `xcodebuild build`, ...) to `--needs compile`. Commands that compile nothing
  (`cargo fmt`, `cargo metadata`) and everything else are left alone.
- A run that would execute a `*UITests` bundle on this Mac is **refused**: it would appear on the
  screen. `-skip-testing:` and `build-for-testing` are fine.
- Under `[nodes] coordinator_only` in `daemon.toml`, any build or test is **refused**, in the words
  of `mason run`'s refusal. The command does not run. File a task, or use `mason check`.
- A refusal is a `permissionDecision: "deny"` with the reason; the session sees it.

## `[hook.bash]`: what is specific to a project

The one place a project's session-hook behaviour goes, in `.mason/mason.toml`:

```toml
[hook.bash]
# Optional. An executable, relative to the project root. It gets the command on stdin and
# prints the command to run. A failure or empty output leaves the command as it was.
rewrite = ".mason/scripts/xcodebuild-signed.sh"

# Extra command patterns: the words a command part starts with, and the class it queues as.
[[hook.bash.pattern]]
match = "just build"
class = "compile"        # or "test-suite"
```

`mason doctor` warns about a project whose `.claude/settings.json` registers a different Bash
hook than `mason hook bash` (or `mason hook guard`).

The built-in patterns live in `crates/cli/src/hookbash.rs`. The agent shims MASON puts on its own
agents' PATH (`crates/daemon/src/agentshim.rs`) are shell scripts with their own copy of the same
rules; keep the two in step.
