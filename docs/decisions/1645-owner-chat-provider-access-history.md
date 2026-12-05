# 1645: an owner chat chooses its provider, model and access, and ended chats can be reopened

Decision: a chat session stores `account`, `model`, `effort` and `access` (`read_only`, the
default, or `write`). The owner changes them between turns (`POST /sessions/{id}/settings`,
refused while `working` or after the session ended) or gives them when opening
(`POST /tasks/{id}/owner-session`). `GET /sessions/choices` lists the registered accounts with
provider, models and effort levels from each adapter's capabilities; clients build the picker
from it. `GET /sessions?state=all&task=N` lists ended sessions too and `POST /sessions/{id}/reopen`
opens an ended one again.

Why: a chat could only use the project's account and the provider's default model, could not
leave a provider that was down, always had the develop step's write access, and vanished from
every list once ended.

Choices:
- **One adapter session per account.** The session row keeps the current account's adapter session
  id (`adapter_session`) and the newest message that session has been told of (`seen`). Switching
  account stashes both in `owner_session_accounts` and loads the new account's, if it has any.
  A provider's session id is never given to another provider.
- **Replay.** An account with no adapter session starts one whose first prompt is the task's draft,
  MASON's stored transcript, then the owner's message (`replay_prompt`). The transcript has owner
  and agent messages in full, tool, edit and notice rows as one line each, no status or plan rows,
  and is cut from the oldest end to `REPLAY_MAX_CHARS` (60,000) with a first line saying how many
  lines were left out. A session returning to an account that has one resumes it and is given what
  it missed (`id > seen`) before the owner's message (`catch_up_prompt`).
- **Model.** The model is an account's own: changing the account clears it. A new model on the same
  account resumes where the adapter reports `model_on_resume` (Claude does: `--model` and
  `--resume` together); otherwise the adapter session is dropped and the next turn replays.
  With no model chosen the account's `model` from providers.toml is passed.
- **Access.** `SessionSpec.access` (`None` for every unattended step, so they are unchanged).
  Claude maps `ReadOnly` to `--permission-mode plan` (else `dontAsk`); Codex to `-s read-only`
  (else `workspace-write`). OpenCode has no read-only mode: `AgentCaps.read_only_mode` is false and
  the daemon refuses a read-only chat on it (when settings are changed and when a message is sent)
  with a message saying to choose `write` or another account. Changing to `write` is an
  intervention (`session_write`); reopening is one too (`reopen_session`). A health session is
  never writable.
- **Not a MASON guard.** Read-only is enforced by the provider's own mode. MASON checks only that
  the adapter has one; it does not inspect the agent's commands, and the command guard hook
  stays what it was.
- **Reopen.** An ended task session reopens if the task has no other open one, and resumes its
  adapter session. An ended health session's checkout is gone for good: it reopens read-only in the
  project's own directory, and only while no other health session is open.
- **Transcript.** Each turn's `status` row starts with `account`, `provider` and the requested
  `model` (the CLI's reported model replaces it); a turn whose adapter reports nothing still gets
  one. A settings change and a reopen are `notice` rows (`what`: `settings`, `reopened`).
- Migration: four columns on `owner_sessions` and the `owner_session_accounts` table; existing
  sessions become `read_only`.

Trust: no path in `PROTECTED` is touched except the new exit script `scripts/exit/s1655.sh`.

Not verified: a real Claude or Codex CLI (plan mode with `--resume`, `--model` on resume and Codex's
`-s read-only` are as their documentation says, not run here; Codex's `-m` before `resume` is
believed, not tried, so `model_on_resume` is false for it); the clients. A returning account's
resumed session may have been started on a different model than the one now chosen when the adapter
cannot resume with another; the daemon does not record the model per adapter session.
