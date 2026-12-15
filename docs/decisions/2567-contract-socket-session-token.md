<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2567 Every contract socket call carries its session's token

Each step's contract server listens on `<data>/s/<key>.sock` and answered anyone who connected. Every step runs as the owner's user, so a develop agent of one task could call `submit_review`, `submit_change`, `run_check` or `file_proposal` on another task's socket.

Decision: every request line must carry `"token"`. A step run's token is its run token (`principal::make_token`, `"r<run>." + HMAC(owner secret, "mason-run" || run)`). Any other session (refine, health, recovery, chats, release setup, new project, diagnose, prompts eval, critic, validate, ...) gets `"s<name>." + HMAC(owner secret, "mason-session" || name)` for its own socket name. Both are recomputed, so nothing is stored and a daemon takeover keeps them. `ContractHandle::set_token` makes the server compare in constant time; a wrong or missing token gets `{"ok":false,"text":"this contract socket belongs to another session"}` and runs nothing. The first refusal per session is logged with the caller's pid (`LOCAL_PEERPID` / `SO_PEERCRED`). `<data>/s` is 0700 and sockets are bound under umask 0077.

Delivery: adapters read the token from the session's `ContractHandle` and put `MASON_CONTRACT_TOKEN` in the agent's environment and in the MCP server's environment (claude `mcp.json`, written 0600; opencode config in an environment variable; copilot and antigravity config files, now 0600). Codex gets `-c mcp_servers.mason.env_vars=["MASON_CONTRACT_TOKEN"]`, which names the variable and forwards its value from the CLI's own environment: no token in any argument. `mason-mcp`, `mason hook edit` and the five fake agents add the token to each line.

Production code starts a server through `contract_token::ServeSession::serve_session`; a unit test fails if any daemon source calls `.serve(` directly.

Limits: the token stops a call by accident or by a careless script. A deliberate same-user agent can still read another session's token (`ps -E`, the `mcp.json`) until steps are sandboxed; the call is then deliberate and the first one is logged.

Step-host files (investigated, not changed): see docs/stages/s2811.md.
