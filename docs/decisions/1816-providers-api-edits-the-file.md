# 1816: The Providers API edits `providers.toml`, and MASON never logs a CLI in

Status: accepted (stage 2041, task #1647, LLM provider batch).

## Decisions

- **The file stays the source of truth.** `POST /providers/order`, `POST /providers` and `DELETE /providers/{name}` edit `providers.toml` as text with `toml_edit`, so the owner's comments and layout survive. The edited text is read back by `parse_providers` plus `resolve_files` (the parser the daemon starts with) and by the `[llm]` conflict check before it is written (to a temporary file, then renamed). A refused edit changes nothing and returns the parser's own message with status 400.
- **Order is `priority`.** The names given become priorities 1, 2, ... in that order; every account must be named once, so a half list cannot leave two accounts tied by accident. A comment on a `priority` line stays.
- **Changes apply at once.** `Daemon.accounts` is now `providers::Accounts`: a slice that is leaked and swapped on reload (as the project registry does), so every reader keeps a plain borrow and no guard. After a write, and on `provider_api::reload`, the broker's per-account session capacity is set (`Broker::sync_llm_accounts`); a capacity the owner fixed in `[llm]` or by a live limit stands. A removed account keeps its idle capacity entry. A hand edit of the file is not watched; `reload` is the call for it.
- **No login by MASON.** `add` returns `instructions`: install the CLI, log it in yourself, put secrets in the env file, then `mason provider test NAME`. The adapter registry carries `install` and `login` text for the Providers screen (`GET /providers/adapters`); MASON never runs either.
- **Remove is refused** while a session runs on the account (409), while a project's `account` or `accounts` names it, and when it is the last account (the parser refuses an empty file).
- **Test is the CLI, in the background.** `POST /providers/{name}/test` runs `mason provider test NAME` (the CLI beside the daemon's `mason-mcp`, or `DaemonConfig.cli_bin`), keeps its output (400 lines) and its exit code in memory per account, and pokes the monitors at each line and at the end. The last test is in `GET /providers` and `GET /providers/{name}/test`. Not kept over a restart.
- **DELETE over the socket.** The WebSocket `Raw` command accepts `DELETE`; a viewer is refused as for any change.
