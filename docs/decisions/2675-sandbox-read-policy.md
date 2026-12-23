# 2675: Sandbox read policy, cleared environment; default flip and throwaway HOME deferred

Status: accepted (stage s2923, task #2407). Since task #3697 the daemon fills the read lists and
the default is settled (stays `none`): see decision 3396, which supersedes the parts of points 1 and
3 that say otherwise.

## Context

An agent's code reaches the machine through the agent CLI and through the commands the daemon
runs for it (`run_check`, suites, scripts). The sandbox had no read boundary, and the daemon's
commands ran with its whole environment (`SSH_AUTH_SOCK`, tokens).

## Decision

1. `SandboxPolicy` gains `deny_read` and `allow_read`. `sandbox-exec` emits every
   `(deny file-read* ...)` before the `(allow file-read* ...)` carve-outs; bubblewrap puts
   `--tmpfs` over each existing denied directory, then re-binds the carve-outs. `default_deny` and
   `step_carve_outs` name the sets. Nothing fills the lists yet, so no behaviour changes.
2. Commands the daemon runs (`hostedcheck.rs`, `suites.rs::run_hosted_once`,
   `jobs.rs::run_command_on`) spawn with `clear_env: true` and an environment from
   `runenv::clean_env`: `PATH`, the base names shared with node jobs, tool and
   `CARGO_*`/`RUST*`/`LC_*`/`MASON_*` names (secret-looking names excluded), the suite's `env:`
   needs, then what the daemon composed for the run. This is unconditional.
3. Not done, awaiting the owner's trial and their own record: the throwaway `HOME` (and how
   Claude settings reach it: copy `settings.json`, `CLAUDE.md`, `skills/` recommended, against
   pointing `CLAUDE_CONFIG_DIR` at the real `~/.claude`, which exposes credentials and
   transcripts), wiring `wrap_argv` into the daemon's three spawns, and flipping the code
   default to `sandbox-exec`/`bubblewrap`. The default stays `none`.

## Consequences

A suite that read an undeclared variable from the daemon's environment now fails until it
declares `env:NAME`.
