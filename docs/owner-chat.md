# Owner chat and owner steps

What the owner sees, and what the agent may and may not do. Details: decisions 1607 (message
model), 1645 (provider, model, access, history) and 1608 (owner steps).

## The chat

Every task has a chat the owner can open from its page (or from the Active sessions panel). The
owner writes; the agent answers as a turn on its own thread. The transcript shows the owner's and
the agent's messages in full, one row per tool call, edit, plan and notice, and a status row per
turn naming the account, provider and model that answered. While a turn runs the agent's text so
far shows as a partial bubble (for adapters that stream it), and **Stop** ends the turn and keeps
the session. A message typed during a turn is queued and sent when it ends.

## Provider, model and access

The header names the account, provider, model and access. Between turns the owner may change them.
Switching to another account hands the new agent MASON's stored transcript as its first prompt
(the task's draft, then owner and agent messages in full, other rows as one line each, at most
60,000 characters); switching back resumes the old agent's own session and tells it what it
missed. A chat is read-only unless the owner chooses `write` (an intervention, recorded). The
read-only mode is the provider's own, not a MASON guard.

## Owner steps

A decision card option can carry steps: commands only the owner can run on a machine (a registered
node or the coordinator). Such an option is marked "needs you on <machines>", and picking it opens
the **Instructions dialog** instead of answering. The owner ticks each step done, skipped or
changed (with a note). Writing in the dialog opens a steps chat about that option; its agent may
call `revise_steps` to give a new version of the steps (the card and its hash do not change; ticks
carry over for steps whose host, directory and command did not change). **Done** sends the answer
with `steps_run`; the waiting agent resumes with a note that names the version the owner followed
and each step's state and note.

## Setup steps of a New Project session

A New Project session keeps its own steps (task 2115). A step may be a page to open (`url`) and may
name a `check` the daemon runs when the owner ticks it: `file:<path>` (under the config directory,
mode 0600 or stricter, content never read), `env:<NAME>`, `host_token:<provider>:<token_ref>[:scopes]`,
`tool:<machine>:<name>`, `remote:<url>`. `GET /newproject/{id}/steps` lists them;
`POST /newproject/{id}/steps/{n}` with `done`, `skipped` or `changed` runs the check. Create stays
refused until every step with a check has passed or been skipped. The owner's messages in the dialog
go to the same session, with the steps and their last check results as context.

## New Project from the terminal

`mason new` runs the whole New Project flow in a terminal, with the same session and endpoints.
See [new-project.md](new-project.md).

## Handing a chat to the provider's app

`mason session handoff <id>` opens an owner session in the Claude or Codex app on this machine;
`--print` shows what `POST /v1/sessions/{id}/handoff` (owner only) answers and opens nothing;
`--json` prints that answer with `opened` and `resumed` after trying. No turn is started.

**Until Done.** MASON cannot see the app working, so once it has opened, the session is marked as
handed off (the same call with `{"opened": true}`; a failed opening marks nothing). While it is:

- the task's next agent step does not launch, and its wait says the session is open in Claude (or
  Codex) and that Done releases it. Other tasks are not held, and a step already running is not
  stopped: handing off beside one needs `--confirm`;
- a message or a settings change in MASON is refused, so two programs never write to one session;
- `mason session done <id>` (`POST /v1/sessions/{id}/done`, owner only) ends it, and the session
  can be continued here or handed off again;
- it also ends by itself `[sessions] idle_end_h` hours (default 24; 0: never) after the hand-off,
  with a notice in the transcript.

**What is handed over:** the folder of the chat; the agent's own session when there is one the
account can resume (mode `resume`); and a brief file, `.mason-handoff-*.md` in that folder, with
the chat's draft or seed, the transcript so far and how to hand results back. Git ignores the file
(an entry in the repository's `info/exclude`), and known secret shapes are removed from it. In mode
`new` the app gets a short prompt that names the file, filled in and not sent. A resumed session
is not given the brief: the file is there to read, and the agent has its own history, which may
lack what another account said.

- Claude resumes with `claude --desktop --resume <id>`, which needs the command line signed in with
  a Claude account. If that fails, a new session opens with the prompt, and the command says why.
  The app asks to confirm the folder of a new session.
- Codex opens `codex://threads/<id>`, or `codex://threads/new`.

**What the app cannot do:** it has none of MASON's tools (`ask`, `revise_steps` and the rest), so
New Project, its plan, release setup, CI setup and steps chats are refused. What is said in the app does not
come back into MASON's transcript. File work with `mason task add` and answer a question with
`mason task answer`; MASON lands work only through its tasks. The read-only setting of a MASON chat
does not apply there: the app's own permissions do.

The command refuses a folder that is on another host. Exit code 3 means no app on this machine
handles the provider's links (or the link could not be opened), so a caller can use the terminal.

**From the macOS monitor.** Settings, *Agent sessions*, *Open agent sessions in*: **Native app**
(the default) or **MASON**. It is this monitor's own preference. With Native app, the task page's
Chat, the health banner, the Active sessions panel, the review popup, Get help, Talk to it and a
reopened session run `mason session handoff` (the App Store build, which cannot, opens the
new-session link itself). New Project and its plan, release and CI setup, steps chats, decision
cards and Make fixes stay in MASON. With no app the provider's command line opens in Terminal; if
that fails too, or the daemon is on another machine, MASON's chat opens. One line says which and
why. A handed-off session offers Open again, Done and Continue in MASON. See decision 4480.

## What the agent may not do

- It never runs the steps. MASON does not run them either: nothing in this path executes a command
  on a node.
- A steps chat's agent advises and has one tool, `revise_steps`; it cannot answer the card.
- A task chat's agent is read-only by default and changes nothing in the task's tree unless the
  owner chose `write`.
