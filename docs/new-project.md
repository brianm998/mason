# Starting a project from nothing

The New Project wizard starts a project that does not exist yet. You describe what you want to
build; an agent (Opus by default) interviews you, checks whether this Mac and the paired nodes can
build it, and, when you press Create, MASON makes a git repository set up for MASON and registers
it. Then it proposes starter tasks, you approve them, and you watch them run.

It works in the monitor (the New Project page) and in a terminal with `mason new`. Both call the
same daemon endpoints, so a session started in one can be continued in the other.

To adopt a repository that already exists, use Add Project or `mason adopt` instead. See
[How this differs from Add Project](#how-this-differs-from-add-project).

## The flow

1. **Interview.** The agent asks a few questions at a time, each with its recommended answer: what
   it is and who it is for, the platforms, the language and stack (or "choose for me"), where the
   repository lives, a project id, and the folder and root. It keeps the answers in a *brief*,
   which you can read at any time (`/brief` in the terminal).
2. **Assessment.** MASON gathers what this Mac and each paired node have (OS, memory, disk, GPU,
   toolchains, simulator runtimes). The agent judges the stack against that list only and records,
   per machine, whether it can build and test it, what is missing and how you would get it. If no
   machine can test the project, Create is blocked until you change the stack or install the tool.
3. **Setup steps.** What only you can do (a token, a host setting, a toolchain on a node) is
   listed as steps. Each step may have a check. You do the step, tick it done (or skipped, or
   changed with a note), and MASON runs the check.
4. **Create.** When the brief is confirmed and every step with a check has passed or been skipped,
   Create makes the repository (on the host first, if you chose one), writes the starter files and
   `.mason/`, and registers the project. A harmless proof task is filed as proposed.
5. **Starter tasks.** The agent proposes 3 to 8 tasks: a walking skeleton that builds and has one
   test, CI for the host when there is one, then the first real slice. You can edit or remove
   some, then approve. Approved tasks are filed and the proof task is canceled. They run like any
   other task; open the project's page to watch.

## Two modes: skeleton and design

A session opens in one of two modes (`POST /newproject {mode}`; absent means `skeleton`, any other
word is a 400).

- **Skeleton** is the flow above: a short interview, then Create as soon as the brief is complete.
- **Design** is for a project you have thought about at length. The agent is your design partner:
  it reads your description, asks about the problem, who it is for, the approach, the constraints
  and every open question (a few at a time, each with a recommended answer), records each
  decision, and writes `STARTUP.md` in the draft directory. The setup interview still runs, because
  Create needs the brief. The agent does not propose starter tasks in design mode: tasks are
  planned from the spec after Create.

`STARTUP.md` must have these `## ` headings, each with a body: Problem, Goals, Non-goals, Approach
(architecture, stack, components), Decisions (each open question and your answer), Open questions
(it must say `None`; an empty section also passes), Milestones (Milestone 1 is the first iteration
you can test; it has an "Acceptance criteria" list with at least one item), Acceptance criteria,
How to try it (what you do to test Milestone 1).

The agent calls `spec_ready`; MASON checks the file and a refusal lists exactly what is missing.
On a pass the spec is `proposed` and the clients show it (`GET /newproject/{id}/spec` returns
`{state, text, problems, why}`, `state` being `draft`, `proposed`, `approved` or `blocked`).
**Approve** (`POST /newproject/{id}/spec/approve`, owner only) works only on a `proposed` spec
whose file is unchanged, and tells the agent. Any later change to `STARTUP.md` puts the state back
to `draft`. Until the spec is `approved`, `ready_to_create` is refused for the agent and Create
answers 409 `spec_not_approved`. Create commits `STARTUP.md` at the repository root.

If the agent cannot reach a detailed spec it calls `spec_blocked` with the reason; the state shows
as `blocked`, and the client puts Cancel and Fall back in front of you. It is not final: you may
keep talking, and a later `spec_ready` replaces it.

- **Fall back** (`POST /newproject/{id}/fallback`, owner only) turns the session into a skeleton
  session: the brief and draft files stay, `STARTUP.md` stays as a plain draft file and gates
  nothing, and the agent is told to finish as a skeleton with the ordinary starter tasks.
- **Cancel** is `POST /sessions/{id}/end`, which removes the session's scratch directory with the
  draft (so `STARTUP.md` too). Nothing was made outside it before Create.

## The planning session (design mode)

When Create succeeds in design mode, the daemon opens a fresh owner session of kind
`newproject_plan`, tied to the new project, with the design session's account, model and effort.
It does not inherit the design conversation: its seed names `STARTUP.md` in the new repository,
gives the machine assessment and the brief as data, and asks for a plan of every milestone. Its
working directory is the new repository, which it only reads. It shows in Active sessions as
"Planning: <project>", and you can open it and talk to it. Skeleton mode opens no planning session.

The agent files the work with `file_plan {tasks: [{key, title, body, after, priority,
milestone}]}`: 1 to 60 tasks, the checks of the starter tasks (titles, unique keys, `after` only
for earlier tasks) plus a `milestone` that is a whole number from 1, at least one Milestone 1 task,
and no task waiting for a later milestone. A refusal lists every problem. On a pass the tasks are
filed in order in the project as queued and explored tasks, the proof task is canceled, and the
plan (per task its id and milestone) is stored in the design session's brief under `_plan`, so it
survives a restart. You do not approve the tasks one by one: they proceed as normal, and you can
cancel or edit any of them as usual. The design session's chat gets a `plan_filed` notice.

If the agent calls `plan_blocked {why}`, or the planning session ends before `file_plan` passed,
the plan is `failed` with the reason (a `plan_failed` notice). `POST /newproject/{id}/plan/retry`
(owner only) opens a fresh planning session. A daemon restart while the session works marks that
turn interrupted, as for every owner session; write to the session to carry on, or retry.

`GET /newproject/{id}` carries `plan {session, state, why, tasks: [{id, title, milestone}]}`
(`state` is `planning`, `filed` or `failed`), and `GET /projects/{name}/plan` the same by project
with each task's current state.

## Milestone ready to test

Each landed task is announced on its own, which does not say when there is something to try. For
a project with a stored plan, MASON watches the lowest milestone not yet announced. When every
task of it is landed, or canceled by you with at least one landed, it raises one alert of kind
`project_ready`, key `project_ready:<project>:<milestone>`: "<project>: Milestone N is done and
ready for you to test", the `How to try it` section of `STARTUP.md` on the base branch (the first
eight lines, with a pointer to the file) and the number of tasks landed. A milestone with a task
that failed or is held raises nothing; the failure alerts cover it, and later milestones wait for
it. The raise is recorded in the plan (`_plan.announced`), so a restart does not repeat it, and
the next milestone gets its own alert when it completes.

The alert stays in the alert list until you acknowledge it and is spoken once, with no reminder
rounds. By default it goes to the monitor, sound, speech, push after 10 minutes, email after 60 and
the phone. Route or silence it in `notify.toml` like any kind:

```toml
[routing.project_ready]
monitor = "0"
speech = "0"          # leave out push, email and apns to drop them
```

## Fully local, or on a host

- **Fully local** needs nothing: a repository in the chosen root on this Mac, no remote, no token.
  CI is not proposed.
- **A host** (GitHub today) creates the repository there first, then clones it. This needs a token
  (see below). Private is the recommended default.

Hosts that can create a repository are those whose adapter supports it; the choices list shows
exactly the ones this daemon has. A plugin adds one by implementing the repository-creation call
of the host service (task 2112; see [plugin-protocol.md](plugin-protocol.md) and
[adapters.md](adapters.md)) and declaring what it needs. The wizard then offers it with no other
change.

## Where tokens go

Never paste a token into the chat, in the monitor or in the terminal. The agent is told not to ask
for one, the daemon removes secret-shaped text from your messages, and `mason new` refuses to send
a line that looks like a token and says where the file goes instead.

For GitHub, put the token in `~/.config/mason/<project id>-github-token` with mode 600
(`chmod 600 ~/.config/mason/<project id>-github-token`). The brief refers to it as
`file:/Users/<you>/.config/mason/<project id>-github-token`; the daemon reads the file itself. An
environment variable also works (`env:NAME`). The fine-grained token page is
<https://github.com/settings/personal-access-tokens/new>: access to the repository, and the
permissions Contents, Pull requests, Issues and Actions (read), plus Administration (write) only
to create the repository. A classic token with the `repo` scope also works.

## The checks, and what MASON does not do

A step's check is one of: `file:<path>` (a file under the config directory that exists and is
readable only by you; its content is never read by the check), `env:<NAME>`,
`host_token:<provider>:<token_ref>[:scopes]` (the token works on the host and has the scopes),
`tool:<machine>:<name>` and `remote:<url>`. Checks only read.

MASON will:

- inspect this Mac and the paired nodes (read-only) and show you the result;
- create the repository and register the project, only when you press Create (or `/create`);
- file the starter tasks, only after you approve them.

MASON will not:

- run a setup command itself. It shows the command; you run it. Nothing in this path executes a
  command on a machine for you;
- ask for, read into the chat or send a secret to the agent;
- push, fetch or pull for the agent, or create anything on a host before Create;
- start, approve or merge anything on its own beyond what you approved.

## `mason new`

```
mason new [--design | --skeleton] [--prompt-file PATH] [--root DIR] [--model M] [--account A]
mason new --list
mason new --resume ID
```

`mason new` opens a session and starts a chat: the agent's text is printed as it is stored, tool
calls as one dimmed line, notices dimmed. The brief, assessment and setup steps are printed again
when they change. Anything you type is a message to the agent. Commands:

| Command | What it does |
| --- | --- |
| `/brief` | The brief so far. |
| `/assess` | Ask MASON to inventory the machines and give it to the agent. |
| `/steps` | The setup steps with each check's result. |
| `/done N`, `/skip N` | Tick step N done or skip it; the check runs. |
| `/changed N <note>` | You did step N another way. |
| `/create` | Create the repository and register the project. |
| `/tasks` | The proposed starter tasks. |
| `/approve [keys]` | File the starter tasks (all, or e.g. `1,3`). |
| `/spec` | Design mode: the spec's state, its problems, and the `STARTUP.md` text when proposed. |
| `/approve-spec` | Design mode: approve the proposed spec. |
| `/fallback` | Design mode: give up the spec and make a skeleton (asks to confirm). |
| `/cancel` | End the session and discard the draft (asks to confirm; leaves the chat). |
| `/plan` | The planning state, the filed tasks by milestone with their states, and why it failed. |
| `/retry-plan` | Start the planning session again after it failed. |
| `/stop` | Stop the agent's turn in flight. |
| `/quit` | Leave. The session stays open: `mason new --resume <id>`. |

**Choosing the mode.** `--design` and `--skeleton` pick it. With neither, on a terminal, it asks
"Design it now and start building, or just create a skeleton? [D/s]" (Enter means design); without
a terminal it is a skeleton.

**The description (design).** One line cannot hold a design, so: `--prompt-file PATH` reads it from
a file (`-` is standard input; the flag implies `--design`). Otherwise `$VISUAL` or `$EDITOR` opens
a temporary file with a short header of `#~` lines (what to write: the problem, the approach, the
open questions); those lines are removed when you save, and an empty result starts nothing. With no
editor set, it says so and reads lines until one holding only `.`. The text is sent with
`mode: "design"` as the first message.

In design mode the `spec`, `spec_blocked`, `plan_filed` and `plan_failed` notices are printed in
words as they arrive (for example "spec proposed ...: /spec to read it, /approve-spec to approve
it"). `--resume ID` works for design sessions and prints the spec and plan state first.

`--list` shows the open New Project sessions. `--root` names the root the project goes in.
`--model` and `--account` override the defaults below.

## `[newproject]` in daemon.toml

```toml
[newproject]
model = "opus"                          # default: opus on a Claude account, else the account's default
effort = "medium"
account = "default"                     # default: a Claude account that can run it
github_api = "https://api.github.com"   # only this file sets it; the brief never can
```

## How this differs from Add Project

| | Add Project (`mason adopt`, `mason init`) | New Project (`mason new`) |
| --- | --- | --- |
| Starts from | a repository that exists | nothing |
| Makes a repository | no | yes, locally or on a host |
| Asks | paths and a few settings | an interview about the product |
| Assesses machines | no | yes |
| Ends with | a registered project and a proof task | a registered project and approved starter tasks |

The wizard needs one registered project already, because its chat borrows that project's agent
settings.

See also [owner-chat.md](owner-chat.md) for the chat and the Instructions dialog.
