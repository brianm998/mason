# 1649: the Copilot CLI adapter, GitHub's own server off, not verified against the real CLI

Status: accepted (task 1639).

Decision: a `copilot` adapter runs `copilot -p` with `--output-format json`, and every session is started with GitHub's built-in MCP server switched off (`--disable-builtin-mcps` and `--disable-mcp-server github-mcp-server`), the MASON server as the only one added (`--additional-mcp-config @file`), `GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP` and every `GH_*` / `GITHUB_*` variable left out of the environment, and `gh`, `git push` and URL fetches denied. Read-only steps (explore, review) may only look: `write` is denied and only a short list of read commands is allowed. The login stays in the CLI's own store. The network host is the Copilot API's, not github.com's.

Why: the CLI ships with GitHub access that a MASON session must not have; MASON is the only bridge to GitHub. Credit exhaustion on the Free plan is a monthly hold, so it maps to a usage-limit hold with the reset the message gives and blocks a `monthly` window; a login problem is `NotLoggedIn`.

Consequence: the CLI was not installed and no Copilot account was reachable, so whether `--output-format json` exists, the flag names and the event shapes are from memory and the fixtures are synthetic (docs/stages/s1659.md). The task said to stop if the CLI cannot emit machine-readable events; that could not be checked, so the adapter is registered but must not be relied on until the owner has run `mason provider test` against the real CLI. No protected path changed.
