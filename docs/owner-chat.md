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

## What the agent may not do

- It never runs the steps. MASON does not run them either: nothing in this path executes a command
  on a node.
- A steps chat's agent advises and has one tool, `revise_steps`; it cannot answer the card.
- A task chat's agent is read-only by default and changes nothing in the task's tree unless the
  owner chose `write`.
