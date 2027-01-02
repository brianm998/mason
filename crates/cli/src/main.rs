// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason`: the command-line client.
//!
//! ```text
//! mason task add <title> [--project P] [--body TEXT | --body-file F | --body -] [--priority urgent|high|normal|low] [--proposed]
//! mason task edit <id> [--title T] [--body TEXT | --body-file F | --body -] [--reason R]
//! mason task list [--state S] [--json]
//! mason task show <id> [--json] [--watch] [--edits [--run N]]
//! mason task cancel <id> [--delete-branch] [--reason TEXT]
//! mason task help <id> [--item NAME] [--print-prompt]
//! mason task move <id> [--to <account>]
//! mason task retry <id> [--from exploring|developing|testing|review|landing]
//! mason logs <id> [--follow]
//! mason task skip <id> (--suite S | --step S | --all) [--reason R] [--deferred]
//! mason debt list [--project P] | run <id> (queues it) | waive <id> --reason R
//! mason quarantine list | add <suite> <test> --owner O --days N [--reason R] | remove <suite> <test> | rerun --project P
//! mason test parse <parser> <file> [--min N]
//! mason task answer <id> <option number | 1,3 for a multi-select card | text> [--context TEXT] [--card HASH] [--as NAME]
//! mason task land-now <id> | force <id> [--reason R]
//! mason landing abandon <batch> --reason R
//! mason landing --conflicts
//! mason landing --verbose
//! mason landing lift-post-land --project P --reason R
//! mason task open <id> [--anyway]
//! mason approve-protected-always [--project P] --for 4h | --until-off | --off | --status
//! mason express on [--project P] [--hours H] --reason R | off | status
//! mason testing-pause start [--project P] [--scope landing|all] [--set waiting|waiting-and-testing|until-empty|list --tasks N,M] [--hours H] --reason R | status | end
//! mason pause [--project P] [--mode all|claims|landing] --for 2h | mason resume [--project P] [--mode M] | mason pause list
//! mason ssh-key list | use <path> [--project P]
//! mason alerts [--all] | mason metrics [--days N]
//! mason health | mason digest [--days N] [--project P] | mason schedule list | run <name>
//! mason review [status | run | set --enabled B --at HH:MM --every-days N]
//! mason triage list | review <id> (--agree | --disagree)
//! mason status [--json] [--watch]
//! mason hosts [--json]
//! mason run --needs compile[=N],... [--exclusive [--quiet]] [--label L] [--origin O] -- <cmd>...
//! mason check [--explain] [--base REF] [--paths P...] [--suite S...] [--dir D] [--json]
//! mason narrowing replay [--since 7d] [--project P] [--json]
//! mason hold --needs R[,R...] [--exclusive] --pipeline NAME --label L [--pid P]
//! mason disk [--json] | mason disk clean [--dry-run]
//! mason targets list [--json]
//! mason cpu [--json] | mason resources [--json] | mason resources limit <resource> <units>
//! mason resources gate <name> <value> | mason resources gate <name> --reset
//! mason remote on | off | status [--json]
//! mason doctor
//! mason init [--yes] [--tracker T] [--agent A] [--sessions N] [--workflow W] [--suites accept|skip] [--base B] [--landing L] [--alerts LIST|none] [--no-prove]
//! mason new | mason adopt | mason remove [--yes]
//! mason remote setup --project P [--runs-on L]
//! ```
//! Global: `--data-dir D`, `--config-dir C` (or `MASON_DATA_DIR`, `MASON_CONFIG_DIR`).

mod adopt;
mod batch_ci;
mod batch_red_tests;
mod check;
mod ci;
mod client;
mod definition;
mod disk;
mod doctor;
mod editcheck;
mod guard;
mod handoff;
mod hookbash;
mod hosts;
mod init;
mod narrowing;
mod new;
mod node;
mod owner_action;
mod phases;
mod placement;
mod progress;
mod prompts;
mod provider_bench;
mod provider_cmd;
mod provider_test;
mod push;
mod release;
mod remote;
mod remove;
mod resources;
mod schedule_run;
mod service;
mod submit;
mod test_groups;
mod testing;
#[cfg(test)]
mod testing_words;
mod tiers;

use client::{CallError, Daemon};
use serde_json::{json, Value};
use std::io::Read;
use std::path::PathBuf;
use std::process::exit;
use std::time::Duration;

const HELP: &str = "\
mason: command-line client for the MASON pipeline

  mason task add <title> [--project P] [--body TEXT | --body-file F | --body -]
                         [--priority urgent|high|normal|low] [--proposed] [--explored]
                         [--after ID[,ID...]]   wait for those tasks to land first
                         [--testing none|smoke|medium|full] [--testing-override]
                            how much testing it needs (none: lint and build only; smoke: plus
                            the smoke set; medium: the default, selected tests; full: full
                            regression); the override (owner only) makes the level exact
  mason task add <title> ... --attach FILE   a screenshot or other file for it (repeatable, owner
                         only); the task starts once the files are stored
  mason task attach <id> FILE...      add files to a task (owner only; 25 MB each, 20 a task);
                                      its steps are told their paths
  mason task detach <id> NAME         remove an attached file (owner only)
  mason task testing <id> <none|smoke|medium|full> [--override]   owner: change it before testing
  mason task add <title> --owner-action ITEMS.json --body SUMMARY   an owner-action task
                         (owner only): a checklist of items {name, scope (repo, var,
                         env:<name> or manual), how and/or blocks (typed: text,
                         command, edit, content), encode, verify}; the body says what
                         it unlocks and why only the owner can do it
  mason task tick <id> <NAME>         mark an owner-action item done (`task show` lists them)
  mason task untick <id> <NAME>       take a tick back (while the task is open; it closes about a
                                      minute after the last tick)
  mason task edit <id> [--title T] [--body TEXT | --body-file F | --body -] [--reason R]
                         rewrite a started or failed task's text (owner only); the next step
                         reads it. Edit when the scope changed, a retry note when a decision
                         applies to one round
  mason task list [--state S] [--json]
  mason task list --pending-issues    open issues the tracker has not imported, with why
  mason task relink <id> --issue N    tie a live task to issue N whose task was canceled (owner only)
  mason task unblock <id> [--from ID[,ID...] | --all]   release a queued task from some or all of its blockers (owner only)
  mason task block <id> --after ID[,ID...]   add blockers to a task that has not started (owner only)
  mason task hold <id> [--reason R] | --off   owner only: keep one task from landing (the other steps go on) until lifted with --off
  mason task revive <id>              put a canceled task whose branch was kept back in the queue (owner only)
  mason task show <id> [--json] [--watch]   with --watch, follow the live step progress
  mason task show <id> --edits [--run N]    the agent's file edits as compact diffs, and per file how often and whether undone
  mason task cancel <id> [--delete-branch] [--reason TEXT]
  mason task help <id> [--item NAME] [--print-prompt]
                                      the help chat of an owner-action task, knowing its items
                                      (owner only); --print-prompt shows its first prompt only
  mason task move <id> [--to <account>]   restart a session waiting at a provider limit elsewhere
  mason task retry <id> [--from STEP] [--restart] [--message TEXT]
                                      the message is shown once in the next round's prompt
  mason task diagnose <id>            ask for a diagnosis of a failed task (owner only)
  mason task brief <id>               the recovery brief a hand-off left on a failed or stuck task (what failed, what was tried, how to resume)
  mason task diagnosis <id> [apply|dismiss N|option N K]   what the diagnosis agent said about a failed task;
                                      apply (its recommended option) or dismiss a pending one
  mason task submit <branch> --project P [--title T] [--body-file F] [--review|--no-review]
                                      hand a pushed, finished branch to the pipeline: it starts at the test
                                      step, is reviewed and lands like any task (--no-review: owner only)
  mason push [--project P] [--override REASON]
                                      push this worktree's commits to the base only after the lint tier,
                                      the build and the selected tests are green on them (--override: lint
                                      and the build only, recorded, and the tip tested at once)
  mason push --install-hook [--project P]
                                      a pre-push hook that refuses a plain push to the base
  mason task approve-protected <id> [--off]   owner only: approve the task's protected file changes in
                                      advance (holds = owner), or stop doing so
  mason express on [--project P] [--hours H] --reason R | off | status
                                      owner only: the queue-wide fast track (a testing pause of scope
                                      landing, set until-empty): tasks reaching landing while it lasts
                                      are fast-tracked too; it ends when the queue is empty
  mason testing-pause start [--project P] [--scope landing|all] [--set waiting|waiting-and-testing|until-empty|list]
                              [--tasks N,M] [--hours H] --reason R | status | end
                                      owner only: fast-track a set of the project's tasks through landing
                                      (an open tests:all debt each) for up to 24 h; `end` stops it now
  mason approve-protected-always [--project P] --for 4h | --until-off | --off | --status
                                      owner only: standing approval of protected file changes in the
                                      project for 1h to 168h (or until turned off); never covers a
                                      weakening finding or an unreadable change, and releases waiting tasks
  mason task waive-weakening <id>           owner only: accept the branch's weakening findings for
                                      its current diff (a later commit needs a new waiver)
  mason task split <id> [--edit | --file F]   show the parts of a refine brief's split; --edit opens
                                      them as one JSON file in $EDITOR (change a title, body, priority
                                      or `after`, or set drop to true on a part) and keeps the edit;
                                      --file F keeps a file made that way
  mason task approve <id> --split     owner only: approve the split brief: one queued task per part
                                      (explored, with the part as its plan), the task itself ends
                                      canceled as an umbrella
  mason task approve <id> [--priority P] [--explore]   let a proposed or deferred task start (queued
                                      at P: urgent, high, normal or low), or an approval step go on.
                                      A task whose refined brief says `ready` skips exploring and
                                      develops from the brief; --explore explores anyway
  mason task refine <id> [--note TEXT]   owner only: run the refine pass by hand on a proposed or
                                      deferred task (again, if it was refined): it reads the issue,
                                      the notes and the code and says what the task needs
  mason task defer <id>               put a proposed task aside (state deferred); it comes back only
                                      by hand: approve, reject or undefer
  mason task undefer <id>             move a deferred task back to proposed
  mason task reject <id> [--reason R] reject a proposed task or an approval step
  mason task send-back <id> [--message M]   owner only: send a task the trust reviewer objected to round again, with its concerns (or M) as feedback
  mason task explore-anyway <id>      explore after all, even if it skipped exploring
  mason task override <id> <key> <value>
  mason task priority <id> urgent|high|normal|low   owner only; re-ranks its waiting requests and landing place
  mason task budget <id> [--raise]    the task's LLM use against its limits; --raise (owner only) doubles them and lets a held task go on
  mason task update-priority <id> urgent|normal   owner only; urgent: its landing takes the daemon's own update over at once
  mason task answer <id> <option number | 1,3 | text> [--context TEXT] [--steps-file F] [--remember] [--card HASH] [--as NAME]
                                      answer the open question or a failed task's diagnosis card (a multi-select card takes 1,3);
                                      the options are listed with the recommended one first; free text (Other) comes last, below the options;
                                      --context adds your words to the answer; the card's hash guards against a stale one;
                                      --steps-file F: JSON, version N and steps [status done|skipped|changed, note],
                                      what you ran of the option's owner steps (shown under it by `task show`)
  mason task refresh <id>             ask the tracker now (what opening a task does)
  mason landing lift-post-land --project P --reason R   owner only: end the post-land hold on admissions, in memory and in the store
  mason landing close-window --project P   owner only: stop waiting for the batch window; the next group forms now and lands with its tests
  mason task land-now <id> [--off] [--batch] [--skip-own-tests-and-regression --reason R] | force <id> [--reason R]   marks the task and records an override and a debt
  mason task open <id> [--anyway]     open an interactive agent in the task's worktree, resuming its session
  mason diagnosis show <id> [--follow]  one diagnosis: subject, state, model, the agent's transcript (--follow: keep printing as it grows); <id> is its number or the live-.. key of a running one
  mason diagnosis chat <id> [--access read_only|write]   open (or return) the owner session about it (owner only)
  mason session list [--all] [--task N] | open <task> [--confirm] [--account A] [--model M] [--effort E] [--access read_only|write]
                                      | handoff <id> [--print] [--confirm] | done <id> | show <id> [--after N] | send <id> <text|-> [--no-wait] [--answers <msg>] | end <id> | reopen <id>
                                      | set <id> [--account A] [--model M] [--effort E] [--access read_only|write] | choices
                                      the owner's chat sessions with an agent (what the monitor's dialog does)
  mason health pipeline [--json] | health check | health history [--limit N]
                                      the pipeline's own health check: what looks wrong now, run a check (it may start a health
                                      session), and what self-correction did and why (plain `mason health` is the report below)
  mason pause [--project P] [--mode all|claims|landing] --for 2h   hold work back (all stops at the next step)
  mason resume [--project P] [--mode M] | mason pause list
  mason provider pause <account> [--for 2h] [--reason R] | mason provider resume <account>
                                      pause an LLM provider (no new session starts on it; running ones finish), or resume it
  mason provider stop <account> [--now] | mason provider start <account>
                                      stop or start a local model's server (its `service`); a stop waits for running sessions unless --now
  mason account hold <name> [--for 2h] [--reason R] | mason account release <name>
                                      hold an LLM account by hand, or release a hold now (try again at once)
  mason alerts [--all]                what needs a look right now (and, with --all, what already cleared)
  mason alerts ack KEY                acknowledge an alert: it stops reminding and stays listed while true
  mason notify [status]               where each condition is routed, and what is set up (notify.toml)
  mason notify test CHANNEL           send a test through sound, speech, push, email or webhook
  mason metrics [--days N]            interventions per landed task
  mason health                        the detectors' findings, verdicts on fixes, recurring jobs, triage review queue
  mason report context [--days N] [--project P]
                                      send-back rate per step by how full the agent's context got
  mason report [--days N] [--project P]   throughput, send-backs, waits, interventions, diagnosis causes, host losses, flakes, debts
  mason digest [--days N] [--project P]   landed, interventions, time by state, skips, forced landings (recorded data only)
  mason schedule list | run <name> [--force]    recurring jobs (introspect, review, <project>/<schedule>); run one now and follow it (a full test follows the record unless --force)
  mason review [status | run]         the nightly pipeline review: its settings, last and next run; run one now
  mason review set [--enabled true|false] [--at HH:MM] [--every-days N] [--model M] [--effort E] [--max-proposals N]
  mason triage list | review <id> (--agree | --disagree)   triage's audited answers and the command's suggestions
  mason task skip <id> (--suite S | --step S | --all) [--reason R] [--deferred]
                                      skip a suite or step by force, even mid-run; records a debt;
                                      --all is a fast track: the task skips the suites, but run_check
                                      and the landing floor still build the change and run the tests it
                                      adds (new #[test] fns, new exit scripts); a red there still stops it
  mason debt list | run <id> | waive <id> --reason R   what was skipped and not yet proven; queue one to run on the base branch, or write it off (owner)
  mason quarantine list | add <suite> <test> --owner O --days N [--reason R] | remove <suite> <test> | rerun --project P
  mason test parse <parser> <file> [--min N]   read a results file the way a suite would, and judge it
  mason prompts eval [--project P] [--step review|diagnose|explore] [--against REV] [--candidate REV]
                                      replay past read-only steps under the prompts of two revisions and grade both
  mason prompts eval add <task> --step S --expect TEXT [--head REV]   write a case from a finished task
  mason logs <id> [--follow]
  mason status [--json] [--watch]     with --watch, follow every running step's progress
  mason hosts [--json]                this Mac, each node and GitHub, with what runs on each now
  mason service install [--print] [--force] | uninstall | status
                                      run masond --managed under launchd (macOS) or a systemd user unit
  mason doctor                        checks the setup, and that `mason` on PATH is this program
  mason init [--yes] [--workflow solo-fast|reviewed-pr|batched-ci|device-mobile|human-gated]
             [--tracker local|github] [--agent claude|codex] [--agent-bin P] [--sessions N]
             [--suites accept|skip] [--base B] [--landing direct|direct-ci|pr|batched]
             [--alerts sound,speech,email,push|none] [--ci-workflow yes|no] [--id ID]
             [--test CMD] [--placement local|favor-local|favor-remote|remote]
             [--land no|merge|push|pr] [--no-prove] [--force]
                                      guided setup: writes .mason/ and the Filing notes on branch
                                      mason/setup and the project file; lands it only on --land
                                      (default no; never pushes otherwise), then registers the
                                      project with a running masond, files the proof task and
                                      opens the monitor; every question has a flag
  mason init --prove-only             file the one harmless first task, once masond knows the project
  mason new [--root DIR] [--model M] [--account A]   start a project from nothing: an interview in the terminal, then Create
  mason new --list | --resume ID   open New Project sessions; continue one (see docs/new-project.md)
  mason adopt [--id ID] [--base B] [--test CMD]   register a project that already has .mason/ (never writes it)
  mason remote setup --project P [--runs-on L]   write .github/workflows/mason-run.yml on a mason/setup-remote branch (nothing pushed)
  mason remove [--yes] [--id ID]      delete the project file, .mason/ and the Filing notes (lists first without --yes)
  mason run --needs compile[=N],... [--exclusive [--quiet]] [--label L] [--origin O] -- <cmd>...
                                      queue for the pipeline's resources, ahead of its work; exits 78
                                      without running <cmd> when this Mac only coordinates ([nodes]
                                      coordinator_only) and a class it needs has limit 0
  mason run ... --pipeline NAME [--priority urgent|high|normal|low] [--progress 0-6]
                                      the same for another pipeline's work: ranked with MASON's tasks, behind a person's
  mason check [--explain] [--base REF] [--paths P...] [--suite S...] [--dir D] [--json]
                                      the suites the test step would select for this worktree's diff, with
                                      the reason; without --explain run them where the test step would
                                      (exit 1 if any is red or did not run)
  mason placement audit [--project P] [--json]   where each suite goes with a node free, and why the rest stay on GitHub
  mason narrowing replay [--since 7d] [--project P] [--json]
                                      what the test selector picks now for each task that landed in the
                                      window, per reason, and the red tests it missed
  mason hold --needs R[,R...] [--exclusive] --pipeline NAME --label L [--pid P]
                                      hold resources for a process's life: prints `granted`, then holds until
                                      stdin closes, --pid exits or it is signalled
  mason resources [--json]            limits, who holds what, and every wait explained
  mason disk [--json]                 what the pipeline's worktrees take, by kind and task state, and
                                      what the next sweep would free
  mason disk clean [--dry-run]        run that sweep now (owner only), or only list what it would remove
  mason cpu [--json]                  where the machine's CPU goes, by task (share of all cores)
  mason targets list [--json]         simulators, emulators and phones, and who has each
  mason resources limit <resource> <units>   change a limit while things run (llm:claude, compile, ...)
  mason resources gate <name> <value>   change a compile gate while masond runs, kept across restarts (compile_cpu_max,
                                      compile_settle_s, compile_jobs, compile_idle_kill_s, syspolicyd_max_pct, thermal_min_pct, thermal_max_c, stall_ms,
                                      memory.floor_mb, disk.floor_gb)
  mason resources gate <name> --reset   go back to resources.toml, or the default
  mason remote mode <mode> [--project P]  placement mode: local, remote, favor-local or favor-remote, for all of MASON
                                      or one project; a task's own is `mason task run-on <id> <mode>|default`
  mason remote on|off|status [--json]  aliases for mode remote / local, and the mode per project and where it came from. Send every compile and test that can go to GitHub Actions there, or bring them back
                                      (suites with remote = false, a device or exclusive always stay here)
  mason hook edit                      the PreToolUse hook MASON gives its agents for Edit, Write and MultiEdit:
                                       the project's .mason/rules on the base commit
  mason hook bash [--needs compile]   optional Claude Code PreToolUse hook: builds go through the queue, and in a
                                      MASON agent session destructive git and rm commands are refused
  mason hook guard                    that refusal alone; MASON registers it for every Claude agent it starts
  mason hook skill --policy <file>    refuse a skill that is not the project's or the owner's; registered the same way
  mason tiers why <path[::fn]>   which code tier a path is in and the rule that decided it
  mason definition check [FILE] [--project P]
                                      validate a definition (default .mason/mason.toml) and dry-run it;
                                      --project also knows P's approved plugin step types
  mason definition dry-run [FILE] [--scenarios FILE]
  mason ssh-key list | use <path> [--project P]   the SSH key a project's pushes use; choose the right one after a push was refused
  mason editor show|op|undo|redo|discard|simulate|apply [--project P]   the pipeline editor, without a screen
  mason definition show [--project P] | reload [--project P]
  mason project reload [--project P]      re-read ~/.config/mason/projects/P.toml, no restart
  mason project set --project P KEY VALUE  change one setting (e.g. max_in_flight 10, the tasks in flight not counting those waiting to land; VALUE `none` unsets it); applies at once
  mason project rename OLD NEW [--yes]    rename a project and keep its history (lists first without --yes)
  mason project fix P KEY                 start a strong-tier diagnosis of a red problem (the Fix button)
  mason project facts P                   what the owner told a project; `facts remove P ID` forgets one
  mason project answer P KEY OPTION [--route tasks|deep|strong] [--context TEXT]
                                          answer a problem's card; a code change goes by the route
  mason project test-groups P             the test groups: border, steps, on red, tests, estimated time
  mason project test-groups P set NAME [--up-to S|none] [--steps a,b] [--on-red red|warn] [--yes]
                                          change one group; the whole set is checked before it is written
  mason project test-groups P remove NAME [--yes] | --preset time [--yes]
                                          remove a group, or write the three groups fast, medium, slow
  mason project show NAME                 the adapters a project runs on and the protections of each
  mason extension list|show|approve [NAME] [--project P]   project extensions; approving is the owner's
  mason intake list [--project P] [--all] [--json]   open issues MASON did not take that you may want to look at, with why (--all adds counts)
  mason intake take <project> <issue#> [--as proposed|queued] [--priority P]   let an issue in (owner only)
  mason intake dismiss <project> <issue#> [--reason R] [--comment]   hide it until the issue is edited (owner only)
  mason intake undismiss <project> <issue#>   bring it back
  mason notice list [--project P] | act <project>/<name>   extension notices in the bar; act runs the notice's button (the owner's)
  mason node pair-code | accept on|off | status | doctor | jobs | stop-jobs | coordinators [remove NAME]
                                      this Mac as a node, taking compile and test runs from a coordinator
  mason node list | add [NAME | --host H:PORT --fp F] [--code C] | remove NAME | use on|off
  mason node load [NAME] [--hours N]  each node's load by hour (24 h; 30 days are kept), --json too
  mason node update NAME | --all      send a node the runtime this coordinator runs, now (`mason update` does it for every node)
  mason node export-runtime --arch arm64|x86_64 --out DIR   the signed runtime and MASON Daemon.app for a node
                                      the coordinator's nodes: found, paired, whether each takes work
  mason lan status                    whether LAN access is on, its port and certificate fingerprint
  mason lan doctor [--json]           check why a phone cannot find or reach the daemon (exit 1 on a failure)
  mason pair [--viewer]               a one-time code (and mason://pair URL) for a phone; 120 s
  mason devices list | revoke ID      paired devices; revoking cuts one off at once
  mason provider list | adapters | order A B C... | map ADAPTER TIER.LEVEL MODEL|builtin | add NAME --adapter A --billing B [--KEY V]... | remove NAME | reload
                                      the provider accounts in the owner's order; changes apply without a restart
  mason provider test <account> [--keep] [--record DIR]   one real explore session on an account, to prove login, MCP and a submission
  mason provider bench <account>      measure a model account: speed, first-token time, a fixed set of tasks
  mason provider stats [--days N] [--json]   per account, measured on MASON's own steps: steps, landed, first try, rejections, red checks, time, tokens, cost
  mason provider stats --by model [--project P]   per project, account, model and effort of a task's first develop session; not a controlled comparison: Opus gets the last rounds and the harder tasks
  mason llm routing [preferred-always|preferred-normally|preferred|balanced]   show or set how new tasks are spread over accounts
  mason llm policy [speed|fiscal-restraint]   show or set the spend policy: fiscal-restraint never starts a session that costs
                                      extra money, tasks wait for a free account; speed uses every account when work waits,
                                      including ones that bill extra
  mason ci setup [start|open] <project> [--json]   chat with an agent that connects (or writes) a project's CI (owner only)
  mason ci setup <project> --connect              write the [ci] that chat proposed (owner only)
  mason release list [--project P] [--train T] [--json]   builds of release trains, grouped by version, the public one marked
  mason release show <id | project/train --last> [--json]   one build: steps, timings, runs, artifacts, notes, outcome
  mason release version <project> [--train T] [--check X.Y.Z] [--json]   last public release, newest build, default version, next build number, and whether a typed version is allowed
  mason release start <project> [--train T] [--version X.Y.Z] [--allow-empty] [--ci-override REASON] [--dry-run]   build a release into a draft
  mason release cancel <id|tag>       stop a running build
  mason release retry <id|tag> [--ci-override REASON]   rerun the failed jobs into the kept draft, or build the version again
  mason release watch <id|tag> [--json]   follow a build
  mason release clear-failed <project> [--train T]   discard a failed build (after upload: its draft is deleted); tags stay
  mason release cleanup <project> [--train T] [--yes]   list the superseded drafts and, after you confirm, delete them from GitHub (owner only; never runs on its own)
  mason usage [--account A] [--json]  each provider account: limit windows, overage, tokens and cost
  mason landing                       batches, phases, freezes, and the landing queue (with each waiting task's conflicts and each batch's plan)
  mason landing --verbose             also each test known red on the base, with its first base and fix
  mason landing --conflicts           the whole conflict graph of the waiting tasks: pairs, files, kind
  mason landing abandon <batch> --reason R   stop a running batch and queue its tasks again (owner only; no strike, debt or send-back)
  mason self                          MASON on its own repository: limits, and changes held for you
  mason proposals held [drop ID]     proposals a weekly cap refused, kept (seen N times)
  mason proposals [--open] [--json]   what agents noticed: source, severity, route, state
  mason proposal show <id> | approve <id> | reject <id> [--reason R]
  mason proposal edit <id> [--title T] [--body B] [--evidence E]   only while it waits for you
  mason proposal file --task N --title T --body B --evidence E [--blocks]   as task N's agent would
  mason proposal publish <id> --preview | --confirm   send an improvement upstream, redacted
  mason proposal poll                 look at the upstream pull requests now
  mason improve \"<what to improve>\" [--project P]   ask MASON to change its own code
  mason update [--channel stable|main|release|branch:X | --sha S] [--rollback [--restore]] [--check] [--now] [--auto]
  mason update --history [--limit N] | --show N   what each takeover cost the work in flight
  mason update status | ack           the runtimes, a rollback alert, an update in progress
  mason config show [--project P]     every step's settings and where each came from
  mason config set <key> <value> --for 2h [--project P] [--owner O]
  mason config unset <key> [--project P] | list [--project P]
  mason help filing                   how to say a task is already explored

Global options: --data-dir D, --config-dir C (or MASON_DATA_DIR, MASON_CONFIG_DIR),
  --as NAME and --reason TEXT (a display name and why; both optional, noted with overrides. The
  daemon decides who you are from your credential, never from --as or MASON_AS)";

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

struct Args {
    rest: Vec<String>,
}

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        match self.rest.iter().position(|a| a == name) {
            Some(i) => {
                self.rest.remove(i);
                true
            }
            None => false,
        }
    }

    fn opt(&mut self, name: &str) -> Option<String> {
        let i = self.rest.iter().position(|a| a == name)?;
        self.rest.remove(i);
        if i < self.rest.len() {
            Some(self.rest.remove(i))
        } else {
            die(&format!("{name} needs a value"))
        }
    }

    fn peek_pos(&self) -> Option<&str> {
        self.rest.first().map(String::as_str)
    }

    fn pos(&mut self) -> Option<String> {
        if self.rest.is_empty() {
            None
        } else {
            Some(self.rest.remove(0))
        }
    }
}

/// Run the session command the daemon gave (`argv`) in the task's worktree and return its exit
/// code. An older daemon gives no `argv`; then it is Claude's, as before.
fn run_session(s: &Value) -> i32 {
    let wt = s["worktree"].as_str().unwrap_or(".").to_string();
    let provider = s["provider"].as_str().unwrap_or("claude").to_string();
    let sid = s["session"].as_str();
    let argv: Vec<String> = match s["argv"].as_array() {
        Some(a) if !a.is_empty() => a
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        _ => {
            let mut v = vec![s["claude"].as_str().unwrap_or("claude").to_string()];
            if let Some(i) = sid {
                v.extend(["--resume".to_string(), i.to_string()]);
            }
            v
        }
    };
    match sid {
        Some(i) => println!("Resuming the {provider} session {i} in {wt}"),
        None => println!("No session to resume; starting a fresh {provider} one in {wt}"),
    }
    let missing: Vec<&str> = s["missing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str())
        .collect();
    if !missing.is_empty() {
        println!(
            "A step's {provider} session also has these, which this shell may not: {}",
            missing.join(", ")
        );
    }
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&wt);
    match cmd.status() {
        Ok(st) => {
            let code = st.code().unwrap_or(1);
            if code != 0 && sid.is_some() {
                eprintln!(
                    "`{}` ended with status {code}. If it said the session was not found, it was \
                     recorded under another working directory or config dir than this shell's: \
                     the agent ran in {wt}, and {provider} keeps sessions under its own config \
                     dir (for Claude `~/.claude`, or $CLAUDE_CONFIG_DIR).",
                    argv.join(" ")
                );
            }
            code
        }
        Err(e) => {
            eprintln!("cannot run `{}`: {e}", argv[0]);
            127
        }
    }
}

/// `mason review status`.
fn print_review(r: &Value) {
    let s = &r["settings"];
    let days = s["every_days"].as_u64().unwrap_or(1);
    println!(
        "Pipeline review: {} at {} every {days} day{} ({}, {}; at most {} proposals)",
        if s["enabled"] == json!(true) {
            "enabled"
        } else {
            "disabled"
        },
        s["at"].as_str().unwrap_or("?"),
        if days == 1 { "" } else { "s" },
        s["model"].as_str().unwrap_or("default model"),
        s["effort"].as_str().unwrap_or("default effort"),
        s["max_proposals"],
    );
    if let Some(p) = r["problem"].as_str() {
        println!("  {p}");
    }
    if r["project"].is_null() {
        println!("  no project of MASON's own is registered ([self]), so no review runs");
    }
    if let Some(t) = r["running_task"].as_u64() {
        println!("  running: task #{t}");
    }
    println!(
        "  next run: {}",
        r["next_run_text"].as_str().unwrap_or("none")
    );
    match r["last"].as_object() {
        Some(l) => println!(
            "  last run: {} {}",
            l.get("completed_text")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            l.get("summary").and_then(Value::as_str).unwrap_or("")
        ),
        None => println!("  last run: none"),
    }
    if let Some(st) = r["last_status"].as_str().filter(|s| !s.is_empty()) {
        println!("  status: {st}");
    }
}

/// `<project>/<name>` of `mason notice act`.
fn split_notice(s: &str) -> Option<(&str, &str)> {
    let (p, n) = s.split_once('/')?;
    (!p.is_empty() && !n.is_empty() && !n.contains('/')).then_some((p, n))
}

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    exit(1)
}

fn or_die<T>(r: Result<T, CallError>) -> T {
    r.unwrap_or_else(|e| die(&e.to_string()))
}

/// The files named for a task, each as the name it is stored under and its bytes. Ends the
/// command when one cannot be read or is over a limit.
fn read_attachments(paths: &[String]) -> Vec<(String, Vec<u8>)> {
    use mason_daemon::attachments as at;
    if paths.is_empty() {
        return vec![];
    }
    if std::env::var("MASON_RUN_TOKEN").is_ok_and(|t| !t.trim().is_empty()) {
        die("only the owner can attach files; a step's agent cannot");
    }
    if paths.len() > at::MAX_FILES {
        die(&at::too_many());
    }
    paths
        .iter()
        .map(|p| {
            let cannot = |e: std::io::Error| -> String { format!("cannot read {p}: {e}") };
            let name = at::clean_name(p).unwrap_or_else(|e| die(&e.to_string()));
            let meta = std::fs::metadata(p).unwrap_or_else(|e| die(&cannot(e)));
            if !meta.is_file() {
                die(&format!("{p} is not a file"));
            }
            if meta.len() > at::MAX_BYTES {
                die(&at::too_large(&name));
            }
            (name, std::fs::read(p).unwrap_or_else(|e| die(&cannot(e))))
        })
        .collect()
}

/// Send one file to task `id`; `release` starts a task that was held for its files.
fn upload(
    d: &client::Daemon,
    id: u64,
    name: &str,
    bytes: &[u8],
    release: bool,
) -> Result<Value, CallError> {
    let release = if release { "&release=1" } else { "" };
    d.upload(
        &format!(
            "/tasks/{id}/attachments?name={}{release}",
            client::percent_encode(name)
        ),
        bytes,
    )
}

/// The words after `mason task answer <id>` as one answer: `1,3` stays as
/// typed, and `1 3` arrives as two words and is joined with a space.
fn answer_text(words: &[String]) -> String {
    words.join(" ")
}

/// Cut what follows a literal `--` off a `task answer` line, so that no global option
/// (`--json`, `--help`) is read out of the answer's text.
fn split_answer_literal(rest: &mut Vec<String>) -> Vec<String> {
    let Some(i) = rest.iter().position(|x| x == "--") else {
        return vec![];
    };
    let words: Vec<&String> = rest[..i].iter().filter(|x| !x.starts_with("--")).collect();
    if !words.windows(2).any(|w| w[0] == "task" && w[1] == "answer") {
        return vec![];
    }
    let tail = rest.split_off(i + 1);
    rest.pop();
    tail
}

/// What is left of `task answer <id>` once its options are read: the reason, and the words
/// that make the answer. A word that looks like an option is refused, so that it is not
/// sent as free text; one with a space (quoted) and whatever followed `--` are text.
fn answer_words(
    a: &mut Args,
    literal: Vec<String>,
) -> Result<(Option<String>, Vec<String>), String> {
    let reason = a.opt("--reason");
    let mut words = std::mem::take(&mut a.rest);
    if let Some(x) = words
        .iter()
        .find(|x| x.starts_with("--") && !x.contains(char::is_whitespace))
    {
        return Err(format!(
            "unknown option {x:?} for `task answer`; to send it as text, write it after `--`"
        ));
    }
    words.extend(literal);
    Ok((reason, words))
}

/// What `land-now` and `force` print: the debts recorded, if any, then what happens now.
fn land_override_reply(r: &Value) -> String {
    let debts: Vec<u64> = match r["debts"].as_array() {
        Some(v) => v.iter().filter_map(Value::as_u64).collect(),
        None => r["debt"].as_u64().into_iter().collect(),
    };
    let note = r["note"].as_str().unwrap_or("");
    if debts.is_empty() {
        return note.to_string();
    }
    let ids = debts
        .iter()
        .map(|d| format!("#{d}"))
        .collect::<Vec<_>>()
        .join(", ");
    let word = if debts.len() == 1 { "Debt" } else { "Debts" };
    format!("{word} {ids} recorded. {note}")
}

fn task_id(a: &mut Args) -> u64 {
    let s = a
        .pos()
        .unwrap_or_else(|| die("which task? give its number"));
    s.trim_start_matches('#')
        .parse()
        .unwrap_or_else(|_| die(&format!("{s:?} is not a task number")))
}

/// `--pipeline NAME [--priority P] [--progress N]`: another pipeline's request.
fn outside_args(a: &mut Args) -> Option<resources::OutsideArgs> {
    let pipeline = a.opt("--pipeline");
    let priority = a.opt("--priority");
    let progress = a.opt("--progress").map(|p| {
        p.parse::<u32>()
            .unwrap_or_else(|_| die("--progress wants a whole number from 0 to 6"))
    });
    match pipeline {
        Some(pipeline) => Some(resources::OutsideArgs {
            pipeline,
            priority,
            progress,
        }),
        None if priority.is_some() || progress.is_some() => {
            die("--priority and --progress go with --pipeline NAME")
        }
        None => None,
    }
}

/// `HH:MM` local time of a time in ms since the epoch (UTC if `date` cannot say).
fn local_clock(ms: u64) -> String {
    let at = ms / 1000;
    std::process::Command::new("date")
        .args(["-r", &at.to_string(), "+%H:%M"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| format!("{:02}:{:02} UTC", at / 3600 % 24, at / 60 % 60))
}

fn finish(a: &Args) {
    if let Some(extra) = a.rest.first() {
        die(&format!("unexpected argument {extra:?}\n\n{HELP}"));
    }
}

fn row(v: &Value) -> String {
    format!(
        "#{:<4} {:<15} {:<10} {}\n      {}",
        v["id"],
        v["state"].as_str().unwrap_or("?"),
        v["project"].as_str().unwrap_or("?"),
        v["title"].as_str().unwrap_or(""),
        v["activity"].as_str().unwrap_or("")
    )
}

/// How long from `now` until `ms` (both ms since the epoch), rounded up: to the minute
/// below 48 hours (`in 2h 59m`), else to the day.
fn ago_until(ms: u64, now: u64) -> String {
    let mins = ms.saturating_sub(now).div_ceil(60_000);
    match (mins / 60, mins % 60) {
        (0, m) => format!("in {m}m"),
        (h @ 1..=47, 0) => format!("in {h}h"),
        (h @ 1..=47, m) => format!("in {h}h {m}m"),
        _ => format!("in {}d", mins.div_ceil(24 * 60)),
    }
}

/// How long a task stayed in a state: `42s`, `5m 03s`, `2h 10m`, `3d 4h`.
fn state_span(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        3600..=86_399 => format!("{}h {:02}m", s / 3600, s / 60 % 60),
        _ => format!("{}d {}h", s / 86_400, s / 3600 % 24),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn ago(ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let s = now.saturating_sub(ms) / 1000;
    match s {
        0..=59 => format!("{s}s ago"),
        60..=3599 => format!("{}m ago", s / 60),
        _ => format!("{}h ago", s / 3600),
    }
}

/// What a row of `triage list` says triage did: the answering session acted (decision 1333),
/// the suggestion command only says what it would do (decision 0048).
fn triage_did(action: &str) -> String {
    match action {
        "answered" | "escalated" => format!("triage {action}"),
        _ => format!("would {action}"),
    }
}

/// Who is acting and why, for the record of interventions. Optional: a required reason adds
/// friction exactly when someone is in a hurry. `--as` and `--reason` are global, read into the
/// environment here, except for the commands that take their own.
fn take_globals(a: &mut Args) {
    // (`reject`, `skip`, `land-now`, `force`, `answer` and `testing-pause` read their own
    // `--reason` and `--as`; for the rest they are global.)
    let reads_own = a.rest.iter().any(|x| {
        matches!(
            x.as_str(),
            "reject"
                | "skip"
                | "land-now"
                | "force"
                | "answer"
                | "testing-pause"
                | "express"
                | "abandon"
        )
    });
    // More commands read their own, told by their first two words: a lone word such as `add`
    // or `edit` is too common to match anywhere. `intake take --as` says how to file it.
    let (first, second) = command_words(&a.rest);
    let own_as = reads_own || (first == "intake" && second == "take");
    let own_reason = reads_own
        || matches!(
            (first.as_str(), second.as_str()),
            ("landing", "lift-post-land")
                | ("intake", "dismiss")
                | ("quarantine", "add")
                | ("task", "cancel")
                | ("task", "edit")
                | ("task", "hold")
        );
    // Written before the command (`mason --reason R task skip ...`), they are still global.
    while matches!(
        a.rest.first().map(String::as_str),
        Some("--as" | "--reason")
    ) && a.rest.len() >= 2
    {
        let name = a.rest.remove(0);
        let value = a.rest.remove(0);
        std::env::set_var(
            if name == "--as" {
                "MASON_AS"
            } else {
                "MASON_REASON"
            },
            value,
        );
    }
    if !own_as {
        if let Some(who) = a.opt("--as") {
            std::env::set_var("MASON_AS", who);
        }
    }
    if !own_reason {
        if let Some(why) = a.opt("--reason") {
            std::env::set_var("MASON_REASON", why);
        }
    }
}

/// The first two words of the command line that are neither a flag nor the value of `--as`
/// or `--reason`.
fn command_words(rest: &[String]) -> (String, String) {
    let mut words = vec![];
    let mut it = rest.iter();
    while let Some(x) = it.next() {
        if x == "--as" || x == "--reason" {
            it.next();
        } else if !x.starts_with("--") {
            words.push(x.clone());
        }
        if words.len() == 2 {
            break;
        }
    }
    let mut words = words.into_iter();
    (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    )
}

/// What `mason landing lift-post-land` sends.
fn lift_post_land_body(reason: &str) -> Value {
    json!({"reason": reason})
}

/// A command's own `--reason`; one written before the command is in the environment.
fn own_reason(a: &mut Args) -> String {
    a.opt("--reason")
        .or_else(|| std::env::var("MASON_REASON").ok())
        .unwrap_or_default()
}

fn main() {
    // `mason ... | head` closes our stdout: leave quietly, as a command-line tool should,
    // instead of panicking on the failed print.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let text = info.to_string();
        if text.contains("Broken pipe") || text.contains("os error 32") {
            exit(0);
        }
        default_hook(info);
    }));
    let mut rest: Vec<String> = std::env::args().skip(1).collect();
    // Everything after `--` in `mason run` belongs to the command, flags included.
    let mut run_tail: Option<Vec<String>> = None;
    // (Global options may come first: `mason --data-dir D run ...`.)
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--data-dir" | "--config-dir" => i += 2,
            "run" => {
                if let Some(j) = rest.iter().position(|x| x == "--") {
                    run_tail = Some(rest.split_off(j + 1));
                    rest.pop();
                }
                break;
            }
            f if f.starts_with("--") => i += 1,
            _ => break,
        }
    }
    let answer_literal = split_answer_literal(&mut rest);
    let mut a = Args { rest };
    if a.rest.first().map(String::as_str) == Some("--version") {
        println!(
            "{}",
            mason_daemon::version::line(env!("CARGO_PKG_VERSION"), env!("MASON_COMMIT"))
        );
        return;
    }
    if a.rest.is_empty() || a.flag("--help") || a.flag("-h") {
        println!("{HELP}");
        return;
    }
    let default_data = if cfg!(target_os = "macos") {
        home().join("Library/Application Support/mason")
    } else {
        home().join(".local/share/mason")
    };
    let data_dir = a
        .opt("--data-dir")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("MASON_DATA_DIR").map(PathBuf::from))
        .unwrap_or(default_data);
    let config_dir = a
        .opt("--config-dir")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("MASON_CONFIG_DIR").map(PathBuf::from))
        .unwrap_or_else(|| home().join(".config/mason"));
    take_globals(&mut a);
    let json_out = a.flag("--json");
    let cmd = a.pos().unwrap_or_default();

    if cmd == "help" {
        match a.pos().as_deref() {
            Some("filing") => print!("{}", mason_definition::filing::HELP),
            _ => println!("{HELP}"),
        }
        return;
    }

    if cmd == "tiers" {
        let sub = a.pos().unwrap_or_default();
        if sub != "why" {
            die("tiers what? why <path[::fn]>");
        }
        let target = a
            .pos()
            .unwrap_or_else(|| die("tiers why what? give a path or path::fn"));
        finish(&a);
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        match tiers::why(&root, &target) {
            Ok(text) => println!("{text}"),
            Err(e) => die(&e),
        }
        return;
    }

    if cmd == "hook" {
        let sub = a.pos().unwrap_or_default();
        let needs = a.opt("--needs").unwrap_or_else(|| "compile".into());
        let policy = a.opt("--policy");
        finish(&a);
        let edit_check = ["edit-snapshot", "edit-check"].contains(&sub.as_str());
        if !edit_check && !["bash", "guard", "edit", "skill"].contains(&sub.as_str()) {
            die("the hooks are `mason hook bash`, `mason hook guard`, `mason hook edit`, `mason hook edit-snapshot`, `mason hook edit-check` and `mason hook skill`");
        }
        let mut input = String::new();
        let _ = std::io::stdin().read_to_string(&mut input);
        if edit_check {
            // Fails open: without a readable policy there is nothing to check.
            let Some(policy) = policy else { return };
            let policy = std::path::Path::new(&policy);
            if sub == "edit-snapshot" {
                editcheck::hook_snapshot(&input, policy);
            } else if let Some(out) = editcheck::hook_check(&input, policy) {
                println!("{out}");
            }
            return;
        }
        if sub == "skill" {
            // An error exits non-zero, and the hook's command then refuses the call.
            let policy = policy.unwrap_or_else(|| die("`mason hook skill` needs --policy <file>"));
            let env = |k: &str| std::env::var(k).ok();
            match guard::hook_skill(&input, std::path::Path::new(&policy), &env) {
                Ok(Some(out)) => println!("{out}"),
                Ok(None) => {}
                Err(e) => die(&e),
            }
            return;
        }
        let env = |k: &str| std::env::var(k).ok();
        if sub == "edit" {
            if let Some(out) = guard::hook_edit(&input, &env) {
                println!("{out}");
            }
            return;
        }
        // `hook bash` is also in a repository's own settings, which a person's session
        // reads: it refuses only inside a session MASON started (s1107).
        if sub == "guard" || env("MASON_STEP_KIND").is_some() || env("MASON_TASK").is_some() {
            if let Some(out) = guard::hook_guard(&input, &env) {
                println!("{out}");
                return;
            }
        }
        if sub == "guard" {
            return;
        }
        // The rewritten command runs in a shell that may not have `mason` on its PATH.
        let mason = std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(String::from))
            .unwrap_or_else(|| "mason".into());
        let parsed: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
        let ctx = hookbash::load_ctx(&parsed, &env, &config_dir);
        if let Some(out) = hookbash::run(&input, &needs, &mason, &ctx) {
            println!("{out}");
        }
        return;
    }

    // Reading a results file needs no daemon: it is the same judgment a suite gets.
    if cmd == "test" {
        let sub = a.pos().unwrap_or_default();
        if sub != "parse" {
            die("the only test command is `mason test parse <parser> <file> [--min N]`");
        }
        let min: u32 = a.opt("--min").and_then(|v| v.parse().ok()).unwrap_or(1);
        let kind = a.pos().unwrap_or_else(|| die("which parser?"));
        let file = a.pos().unwrap_or_else(|| die("which file?"));
        finish(&a);
        exit(testing::parse(&kind, std::path::Path::new(&file), min));
    }

    if cmd == "init" {
        exit(init::run(
            std::mem::take(&mut a.rest),
            &data_dir,
            &config_dir,
        ));
    }
    if cmd == "adopt" {
        exit(adopt::run(std::mem::take(&mut a.rest), &config_dir));
    }
    if cmd == "service" {
        exit(service::run(
            std::mem::take(&mut a.rest),
            &data_dir,
            &config_dir,
        ));
    }
    if cmd == "node" && a.rest.first().map(String::as_str) == Some("export-runtime") {
        let mut rest = std::mem::take(&mut a.rest);
        rest.remove(0);
        exit(node::export_runtime(rest, &data_dir, &config_dir));
    }
    if cmd == "remote" && a.peek_pos().and_then(remote::Sub::parse) == Some(remote::Sub::Setup) {
        exit(remote::run(std::mem::take(&mut a.rest), &config_dir));
    }
    if cmd == "remote" {
        // Validate the subcommand before the daemon lookup, so a typo gets the
        // command list even when no daemon is running.
        if let Some(other) = a.peek_pos().filter(|w| remote::Sub::parse(w).is_none()) {
            die(&format!(
                "unknown remote command {other:?}: {}\n\n{HELP}",
                remote::COMMANDS
            ));
        }
    }
    // `test` and `bench` need no daemon; any other word goes to them for their message.
    if cmd == "provider" && a.peek_pos().and_then(provider_cmd::Sub::parse).is_none() {
        exit(provider_test::run(
            std::mem::take(&mut a.rest),
            &config_dir,
            &data_dir,
        ));
    }
    if cmd == "prompts" {
        exit(prompts::run(
            std::mem::take(&mut a.rest),
            &config_dir,
            &data_dir,
        ));
    }
    if cmd == "remove" {
        exit(remove::run(std::mem::take(&mut a.rest), &config_dir));
    }

    if cmd == "project" && a.rest.first().map(String::as_str) == Some("show") {
        // The project's file as the daemon would load it (task 2195): the adapters its steps
        // may run on and the protections each runs under. Read locally, no daemon needed.
        a.pos();
        let project = a
            .opt("--project")
            .or_else(|| a.pos())
            .unwrap_or_else(|| die("show which project? mason project show NAME"));
        finish(&a);
        let p =
            mason_daemon::config::load_project(&config_dir, &project).unwrap_or_else(|e| die(&e));
        let ag = p.agent();
        let (_, sandbox) = p.sandbox_report(std::env::var_os("PATH").as_deref());
        if json_out {
            let names: Vec<&str> = ag.adapters().iter().map(|x| x.name()).collect();
            let denied: Vec<&str> = ag.agents_deny.iter().map(|x| x.name()).collect();
            println!(
                "{:#}",
                json!({"project": p.id, "agents": names, "default": ag.provider.name(), "denied": denied, "protections": p.agents_report(), "sandbox": sandbox})
            );
            exit(0);
        }
        println!("project {}", p.id);
        println!("account: {}", p.account);
        println!("preferred adapter: {}", ag.provider.name());
        if let Some(w) = p.lock_warning() {
            println!("warning: {w}");
        }
        println!("{sandbox}");
        println!("agents:");
        for line in p.agents_report() {
            println!("  {line}");
        }
        exit(0);
    }

    if cmd == "doctor" {
        finish(&a);
        let findings = doctor::run(&data_dir, &config_dir);
        let mut bad = false;
        for f in &findings {
            let mark = match f.level {
                doctor::Level::Ok => "ok  ",
                doctor::Level::Note => "note",
                doctor::Level::Warn => "warn",
                doctor::Level::Fail => {
                    bad = true;
                    "FAIL"
                }
            };
            println!("{mark}  {}", f.text);
        }
        exit(i32::from(bad));
    }

    // Looking at a definition needs no daemon.
    if cmd == "definition"
        && matches!(
            a.rest.first().map(String::as_str),
            Some("check" | "dry-run")
        )
    {
        let sub = a.pos().unwrap_or_default();
        let scenarios = a.opt("--scenarios").map(PathBuf::from);
        let project = a.opt("--project");
        let file = PathBuf::from(a.pos().unwrap_or_else(|| ".mason/mason.toml".into()));
        finish(&a);
        // With --project, the step types the project's approved extensions provide are
        // known too, so a plugin step validates offline.
        let loaded = project.as_ref().map(|id| {
            mason_daemon::config::load_project(&config_dir, id).unwrap_or_else(|e| die(&e))
        });
        let plugins = match &loaded {
            Some(p) => mason_daemon::plugins::approved_types(p),
            None => vec![],
        };
        // Whether the project has a full-test schedule with a trigger, for `narrow = true`.
        let full_test = loaded
            .as_ref()
            .map(|p| mason_daemon::schedule::has_full_test_trigger(&p.schedules()));
        exit(if sub == "check" {
            let c = definition::check(&file, &plugins);
            c.max(definition::check_narrow(&file, full_test))
        } else {
            definition::dry(&file, scenarios.as_deref())
        });
    }

    let d: Daemon = or_die(client::find(&data_dir));
    if cmd == "new" {
        act_as_owner();
        exit(new::run_real(std::mem::take(&mut a.rest), &d));
    }
    if cmd == "placement" {
        exit(placement::run(std::mem::take(&mut a.rest), &d, json_out));
    }
    if cmd == "narrowing" {
        exit(narrowing::run(std::mem::take(&mut a.rest), &d, json_out));
    }
    if cmd == "check" {
        exit(check::run(std::mem::take(&mut a.rest), &d, json_out));
    }
    if cmd == "run" {
        let mut uses = resources::parse_needs(
            &a.opt("--needs")
                .unwrap_or_else(|| die("say what it needs: --needs compile")),
        )
        .unwrap_or_else(|e| die(&e));
        if a.flag("--exclusive") {
            uses.insert("exclusive".into(), 1);
        }
        let quiet = a.flag("--quiet");
        if quiet && !uses.contains_key("exclusive") {
            die("--quiet goes with --exclusive");
        }
        let label = a.opt("--label");
        let origin = a.opt("--origin");
        let outside = outside_args(&mut a);
        finish(&a);
        let command = run_tail.filter(|c| !c.is_empty()).unwrap_or_else(|| {
            die("give the command after `--`: mason run --needs compile -- cargo build")
        });
        exit(
            resources::run(&d, uses, label, &command, outside.as_ref(), origin, quiet)
                .unwrap_or_else(|e| die(&e)),
        );
    }
    if cmd == "push" {
        act_as_owner();
        exit(push::run(&d, &std::mem::take(&mut a.rest)).unwrap_or_else(|e| die(&e)));
    }
    if cmd == "hold" {
        let mut uses = resources::parse_needs(
            &a.opt("--needs")
                .unwrap_or_else(|| die("say what to hold: --needs llm:claude")),
        )
        .unwrap_or_else(|e| die(&e));
        if a.flag("--exclusive") {
            uses.insert("exclusive".into(), 1);
        }
        let label = a
            .opt("--label")
            .unwrap_or_else(|| die("name the hold: --label '#483 develop'"));
        let pid = a.opt("--pid").map(|p| {
            p.parse::<u32>()
                .unwrap_or_else(|_| die("--pid wants a process id"))
        });
        let outside =
            outside_args(&mut a).unwrap_or_else(|| die("name the pipeline: --pipeline starpipe"));
        finish(&a);
        resources::hold(&d, uses, &label, pid, &outside).unwrap_or_else(|e| die(&e));
        return;
    }
    if cmd == "release" {
        act_as_owner();
        release::run(&mut a, &d, json_out);
        return;
    }
    if cmd == "ci" {
        act_as_owner();
        ci::run(&mut a, &d, json_out);
        return;
    }
    if cmd == "node" {
        node::run(&mut a, &d, json_out);
        return;
    }
    if cmd == "targets" {
        match a.pos().as_deref() {
            Some("list") | None => {
                finish(&a);
                let r = or_die(d.call("GET", "/targets", None));
                if json_out {
                    return println!("{r:#}");
                }
                println!(
                    "Provider: {}{}",
                    r["provider"].as_str().unwrap_or("?"),
                    r["error"]
                        .as_str()
                        .map(|e| format!(" (last read failed: {e})"))
                        .unwrap_or_default()
                );
                let rows = r["devices"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    println!("No devices are listed.");
                }
                for x in rows {
                    println!(
                        "{:<18} {:<40} {:<8} {:<12} {}",
                        x["kind"].as_str().unwrap_or("?"),
                        x["id"].as_str().unwrap_or("?"),
                        x["os"].as_str().unwrap_or(""),
                        x["state"].as_str().unwrap_or("?"),
                        x["leased_by"]
                            .as_str()
                            .map(|l| format!("leased by {l}"))
                            .unwrap_or_else(|| "free".into())
                    );
                }
                for p in r["pools"].as_array().cloned().unwrap_or_default() {
                    println!(
                        "{:<26} {} of {} in use",
                        p["name"].as_str().unwrap_or("?"),
                        p["used"],
                        p["units"]
                    );
                }
            }
            Some(other) => die(&format!("unknown targets command {other:?}\n\n{HELP}")),
        }
        return;
    }
    if cmd == "remote" {
        // The words were checked before the daemon lookup.
        let sub = a
            .pos()
            .map_or(Some(remote::Sub::Status), |w| remote::Sub::parse(&w));
        let mut project: Option<String> = None;
        let to = match sub.unwrap_or_else(|| die(remote::COMMANDS)) {
            remote::Sub::On => Some("remote".to_string()),
            remote::Sub::Off => Some("local".to_string()),
            remote::Sub::Status => None,
            remote::Sub::Runs => {
                finish(&a);
                let r = or_die(d.call("GET", "/remote/runs", None));
                if json_out {
                    return println!("{r:#}");
                }
                remote::print_runs(&r);
                return;
            }
            remote::Sub::Mode => {
                let m = a.pos().unwrap_or_else(|| {
                    die("which mode? local, remote, favor-local or favor-remote")
                });
                if !matches!(
                    m.as_str(),
                    "local" | "remote" | "favor-local" | "favor-remote"
                ) {
                    die("which mode? local, remote, favor-local or favor-remote");
                }
                project = a.opt("--project");
                Some(m)
            }
            // `setup` needs no daemon and has already run.
            remote::Sub::Setup => die(remote::COMMANDS),
        };
        finish(&a);
        if let Some(to) = &to {
            // Changing where runs go is the owner's act: say who.
            act_as_owner();
            let r = or_die(d.call(
                "POST",
                "/remote",
                Some(&json!({"mode": to, "project": project})),
            ));
            if json_out {
                return println!("{r:#}");
            }
            match &project {
                Some(p) => println!(
                    "{p}: mode {to} (written to its registration file and re-read; the next run uses it)"
                ),
                None => println!(
                    "mode {to} for every project that follows the global mode (the next run, no restart)"
                ),
            }
        }
        let r = or_die(d.call("GET", "/remote", None));
        if json_out && to.is_none() {
            return println!("{r:#}");
        }
        println!(
            "mode {}{}",
            r["mode"].as_str().unwrap_or("?"),
            match (r["changed_by"].as_str(), r["changed_at"].as_i64()) {
                (Some(who), Some(at)) => format!(" (changed by {who} at {at} ms since the epoch)"),
                _ => String::new(),
            }
        );
        if let Some(p) = r["problem"].as_str() {
            println!("  PROBLEM: {p} (treated as local)");
        }
        for p in r["projects"].as_array().into_iter().flatten() {
            println!(
                "  {:<16} {}",
                p["project"].as_str().unwrap_or("?"),
                match p["runs_on"].as_str() {
                    Some(r) => format!(
                        "{} (from {}; GitHub runner {r})",
                        p["mode"].as_str().unwrap_or("?"),
                        p["source"].as_str().unwrap_or("?")
                    ),
                    None if p["nodes_only"].as_bool() == Some(true) => format!(
                        "{} (nodes only: no GitHub setup)",
                        p["mode"].as_str().unwrap_or("?")
                    ),
                    None => "local (no [remote_runs]: always runs here)".to_string(),
                }
            );
        }
        return;
    }
    if cmd == "cpu" {
        finish(&a);
        resources::cpu(&d, json_out).unwrap_or_else(|e| die(&e));
        return;
    }
    if cmd == "resources" {
        match a.pos().as_deref() {
            None => {
                finish(&a);
                resources::show(&d, json_out).unwrap_or_else(|e| die(&e));
            }
            Some("limit") => {
                let name = a
                    .pos()
                    .unwrap_or_else(|| die("which resource? e.g. llm:claude or compile"));
                let units: u32 = a
                    .pos()
                    .and_then(|u| u.parse().ok())
                    .unwrap_or_else(|| die("give the new limit as a whole number"));
                finish(&a);
                // Changing a limit is the owner's act: say who.
                act_as_owner();
                resources::limit(&d, &name, units).unwrap_or_else(|e| die(&e));
            }
            Some("gate") => {
                let name = a
                    .pos()
                    .unwrap_or_else(|| die("which gate? e.g. compile_cpu_max"));
                let reset = a.flag("--reset");
                let value: Option<i64> =
                    if reset {
                        None
                    } else {
                        Some(a.pos().and_then(|u| u.parse().ok()).unwrap_or_else(|| {
                            die("give the new value as a whole number, or --reset")
                        }))
                    };
                finish(&a);
                // Changing a gate is the owner's act: say who.
                act_as_owner();
                resources::gate(&d, &name, value).unwrap_or_else(|e| die(&e));
            }
            Some(other) => die(&format!("unknown resources command {other:?}\n\n{HELP}")),
        }
        return;
    }
    // The project a command is about: --project, or the only one there is.
    let project_of = |a: &mut Args| -> String {
        a.opt("--project").unwrap_or_else(|| {
            let s = or_die(d.call("GET", "/status", None));
            let ps: Vec<String> = s["projects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect();
            match ps.as_slice() {
                [one] => one.clone(),
                [] => die("no projects are configured (see `mason doctor`)"),
                many => die(&format!(
                    "which project? use --project with one of: {}",
                    many.join(", ")
                )),
            }
        })
    };
    match cmd.as_str() {
        "ssh-key" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("ssh-key list | ssh-key use <path>"));
            let project = project_of(&mut a);
            // Choosing a key is the owner's act: say who.
            act_as_owner();
            match sub.as_str() {
                "list" => {
                    let json = a.flag("--json");
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/projects/{project}/ssh-keys"), None));
                    if json {
                        println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
                    } else {
                        for k in r["keys"].as_array().into_iter().flatten() {
                            let mut tags = vec![];
                            if k["on_owner_account"].as_bool().unwrap_or(false) {
                                tags.push("on the repository owner's account".to_string());
                            }
                            if let Some(u) = k["seen_as"].as_str() {
                                tags.push(format!("seen as {u}"));
                            }
                            if k["encrypted"].as_bool().unwrap_or(false) {
                                tags.push("passphrase".into());
                            }
                            if k["in_agent"].as_bool().unwrap_or(false) {
                                tags.push("in the agent".into());
                            }
                            println!(
                                "{}  {}  {}  [{}]",
                                k["path"].as_str().unwrap_or("(agent only)"),
                                k["fingerprint"].as_str().unwrap_or(""),
                                k["comment"].as_str().unwrap_or(""),
                                tags.join(", ")
                            );
                        }
                    }
                }
                "use" => {
                    let path = a.pos().unwrap_or_else(|| die("which key file?"));
                    finish(&a);
                    let r = or_die(d.call(
                        "POST",
                        &format!("/projects/{project}/ssh-key"),
                        Some(&json!({"path": path})),
                    ));
                    println!(
                        "{project} now pushes with {}. The remote accepted it; landing is released.",
                        r["path"].as_str().unwrap_or(&path)
                    );
                }
                other => die(&format!("unknown ssh-key command {other:?}\n\n{HELP}")),
            }
        }
        "editor" => {
            let sub = a.pos().unwrap_or_else(|| {
                die("editor what? show, op, undo, redo, discard, simulate or apply")
            });
            let project = project_of(&mut a);
            let step = a.opt("--step").unwrap_or_default();
            let message = a
                .opt("-m")
                .or_else(|| a.opt("--message"))
                .unwrap_or_default();
            let json_arg = if sub == "op" || sub == "simulate" {
                a.pos()
            } else {
                None
            };
            // Applying is the owner's act: say who.
            if sub == "apply" {
                act_as_owner();
            }
            finish(&a);
            let base = format!("/projects/{project}/editor");
            let body = |s: &Option<String>| -> Option<Value> {
                s.as_ref().map(|t| {
                    serde_json::from_str(t)
                        .unwrap_or_else(|e| die(&format!("that is not JSON: {e}")))
                })
            };
            match sub.as_str() {
                "show" => {
                    let q = if step.is_empty() {
                        String::new()
                    } else {
                        format!("?step={step}")
                    };
                    let r = or_die(d.call("GET", &format!("{base}{q}"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    for l in r["lanes"].as_array().into_iter().flatten() {
                        let cat = l["category"].as_str().unwrap_or("");
                        let nodes: Vec<String> = r["nodes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|n| n["category"] == cat)
                            .map(|n| {
                                format!(
                                    "{} ({}){}",
                                    n["name"].as_str().unwrap_or(""),
                                    n["kind"].as_str().unwrap_or(""),
                                    if n["problems"].as_array().is_some_and(|p| !p.is_empty()) {
                                        " !"
                                    } else {
                                        ""
                                    }
                                )
                            })
                            .collect();
                        println!(
                            "{:<11} {}",
                            l["title"].as_str().unwrap_or(""),
                            nodes.join("   ")
                        );
                    }
                    for e in r["edges"].as_array().into_iter().flatten() {
                        println!(
                            "  {} -{}-> {}{}",
                            e["from"].as_str().unwrap_or(""),
                            if e["kind"] == "on_red" { "red" } else { "ok" },
                            e["to"].as_str().unwrap_or(""),
                            e["bound"]
                                .as_u64()
                                .map_or(String::new(), |b| format!(" (at most {b} times)"))
                        );
                    }
                    for n in r["nodes"].as_array().into_iter().flatten() {
                        for p in n["problems"].as_array().into_iter().flatten() {
                            println!(
                                "  PROBLEM on {}: {}",
                                n["name"].as_str().unwrap_or(""),
                                p.as_str().unwrap_or("")
                            );
                        }
                    }
                    for p in r["problems"].as_array().into_iter().flatten() {
                        println!("  PROBLEM: {}", p.as_str().unwrap_or(""));
                    }
                    println!(
                        "{}{}",
                        if r["dirty"] == true {
                            "draft changed"
                        } else {
                            "draft is the base"
                        },
                        if r["can_undo"] == true {
                            " (can undo)"
                        } else {
                            ""
                        }
                    );
                    for c in r["changes"].as_array().into_iter().flatten() {
                        println!("  this {}", c.as_str().unwrap_or(""));
                    }
                    for c in r["affected"].as_array().into_iter().flatten() {
                        println!("  {}", c.as_str().unwrap_or(""));
                    }
                    if let Some(diff) = r["diff"].as_str().filter(|d| !d.is_empty()) {
                        println!("{diff}");
                    }
                }
                "op" => {
                    let b = body(&json_arg).unwrap_or_else(|| die("give the operation as JSON"));
                    match d.call("POST", &format!("{base}/op"), Some(&b)) {
                        Ok(_) => println!("ok"),
                        Err(e) => die(&format!("refused: {e}")),
                    }
                }
                "undo" | "redo" | "discard" => {
                    let r = or_die(d.call("POST", &format!("{base}/{sub}"), Some(&json!({}))));
                    println!(
                        "{}",
                        if r["changed"] == true {
                            "done"
                        } else {
                            "nothing to do"
                        }
                    );
                }
                "simulate" => {
                    let r = or_die(d.call(
                        "POST",
                        &format!("{base}/simulate"),
                        Some(&body(&json_arg).unwrap_or(json!({}))),
                    ));
                    if json_out {
                        return println!("{r:#}");
                    }
                    for s in r["scenarios"].as_array().into_iter().flatten() {
                        let path: Vec<String> = s["steps"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|x| {
                                format!(
                                    "{}{}",
                                    x["step"].as_str().unwrap_or(""),
                                    if x["outcome"] == "green" {
                                        String::new()
                                    } else {
                                        format!(" ({})", x["outcome"].as_str().unwrap_or(""))
                                    }
                                )
                            })
                            .collect();
                        println!(
                            "{:<44} {}  =>  {}",
                            s["name"].as_str().unwrap_or(""),
                            path.join(" > "),
                            s["end"]
                                .as_str()
                                .unwrap_or(s["error"].as_str().unwrap_or(""))
                        );
                    }
                }
                "apply" => {
                    let r = or_die(d.call(
                        "POST",
                        &format!("{base}/apply"),
                        Some(&json!({"message": message})),
                    ));
                    if r["applied"] == true {
                        println!("applied: {}", r["commit"].as_str().unwrap_or(""));
                    } else {
                        println!(
                            "{}: {}",
                            r["note"].as_str().unwrap_or("not applied"),
                            r["pull_request"].as_str().unwrap_or("")
                        );
                    }
                }
                other => die(&format!(
                    "editor {other}? use show, op, undo, redo, discard, simulate or apply"
                )),
            }
        }
        "intake" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("intake what? list [--project P] [--json]"));
            match sub.as_str() {
                "list" => {
                    let q = a
                        .opt("--project")
                        .map(|p| format!("?project={p}"))
                        .unwrap_or_default();
                    let all = a.flag("--all");
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/intake{q}"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let rows = r["candidates"].as_array().cloned().unwrap_or_default();
                    if rows.is_empty() {
                        println!("no intake candidates");
                    }
                    for c in rows {
                        println!(
                            "{} #{}  {}  (by {})\n    {}",
                            c["project"].as_str().unwrap_or("?"),
                            c["number"],
                            c["title"].as_str().unwrap_or(""),
                            c["author"].as_str().unwrap_or("?"),
                            c["reason"].as_str().unwrap_or("")
                        );
                    }
                    if all {
                        for (project, n) in r["counts"].as_object().into_iter().flatten() {
                            println!(
                                "{project}: {} candidates, {} filtered, {} dismissed",
                                n["candidates"], n["filtered"], n["dismissed"]
                            );
                        }
                    }
                }
                act @ ("take" | "dismiss" | "undismiss") => {
                    let project = a
                        .pos()
                        .unwrap_or_else(|| die(&format!("intake {act} <project> <issue#>")));
                    let number: u64 = a
                        .pos()
                        .and_then(|v| v.trim_start_matches('#').parse().ok())
                        .unwrap_or_else(|| die("which issue? give its number"));
                    let mut body = json!({});
                    if act == "take" {
                        if let Some(v) = a.opt("--as") {
                            if v != "proposed" && v != "queued" {
                                die("--as is proposed or queued");
                            }
                            body["as"] = json!(v);
                        }
                        if let Some(v) = a.opt("--priority") {
                            body["priority"] = json!(v);
                        }
                    }
                    if act == "dismiss" {
                        let v = own_reason(&mut a);
                        if !v.is_empty() {
                            std::env::set_var("MASON_REASON", &v);
                            body["reason"] = json!(v);
                        }
                        body["comment"] = json!(a.flag("--comment"));
                    }
                    finish(&a);
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/intake/{project}/{number}/{act}"),
                        Some(&body),
                    ));
                    if json_out {
                        return println!("{r:#}");
                    }
                    match act {
                        "take" if r["labelled"] == json!(true) => {
                            println!("{project} #{number} taken (labelled)")
                        }
                        "take" => println!(
                            "{project} #{number} taken here; the tracker would not label it: {}",
                            r["label_error"].as_str().unwrap_or("")
                        ),
                        "dismiss" => println!("{project} #{number} dismissed"),
                        _ => println!("{project} #{number} is a candidate again"),
                    }
                    if let Some(e) = r["sync"]["error"].as_str() {
                        println!(
                            "the look at the tracker failed ({e}); the next poll will catch up"
                        );
                    }
                }
                other => die(&format!(
                    "intake {other}? use list, take, dismiss or undismiss"
                )),
            }
        }
        "notice" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("notice what? list or act <project>/<name>"));
            match sub.as_str() {
                "list" => {
                    let q = a
                        .opt("--project")
                        .map(|p| format!("?project={p}"))
                        .unwrap_or_default();
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/notices{q}"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let rows = r["notices"].as_array().cloned().unwrap_or_default();
                    if rows.is_empty() {
                        println!("no notices");
                    }
                    for n in rows {
                        println!(
                            "{}/{}  {}  {}",
                            n["project"].as_str().unwrap_or(""),
                            n["name"].as_str().unwrap_or(""),
                            if n["showing"].as_bool() == Some(true) {
                                "showing"
                            } else {
                                "quiet"
                            },
                            n["text"].as_str().unwrap_or("")
                        );
                    }
                }
                "act" => {
                    let target = a
                        .pos()
                        .unwrap_or_else(|| die("notice act <project>/<name>"));
                    let Some((project, name)) = split_notice(&target) else {
                        die("notice act <project>/<name>")
                    };
                    // Running the button is the owner's act: say who.
                    act_as_owner();
                    finish(&a);
                    let r = or_die(d.call("POST", &format!("/notices/{project}/{name}/act"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let msg = r["message"].as_str().unwrap_or("");
                    if r["ok"].as_bool() == Some(true) {
                        println!("{}", if msg.is_empty() { "done" } else { msg });
                    } else {
                        die(if msg.is_empty() {
                            "the notice's action failed"
                        } else {
                            msg
                        });
                    }
                }
                other => die(&format!("notice {other}? use list or act")),
            }
        }
        "extension" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("extension what? list, show or approve"));
            let name = a.pos();
            let project = project_of(&mut a);
            // Approving is the owner's act: say who.
            if sub == "approve" {
                act_as_owner();
            }
            finish(&a);
            let base = format!("/projects/{project}/extensions");
            let r = match sub.as_str() {
                "approve" => {
                    let n = name
                        .clone()
                        .unwrap_or_else(|| die("extension approve NAME"));
                    let r = or_die(d.call("POST", &format!("{base}/{n}/approve"), None));
                    if !json_out {
                        println!(
                            "approved {n} {} (by {})",
                            r["hash"].as_str().unwrap_or(""),
                            r["approved_by"].as_str().unwrap_or("")
                        );
                    }
                    r
                }
                "list" | "show" => or_die(d.call("GET", &base, None)),
                other => die(&format!("extension {other}? use list, show or approve")),
            };
            if json_out {
                return println!("{r:#}");
            }
            if sub != "approve" {
                for e in r["extensions"].as_array().into_iter().flatten() {
                    let n = e["name"].as_str().unwrap_or("");
                    if sub == "show" && name.as_deref().is_some_and(|w| w != n) {
                        continue;
                    }
                    println!(
                        "{n}  {}  {}  {}",
                        e["status"].as_str().unwrap_or(""),
                        e["hash"].as_str().unwrap_or(""),
                        e["provides"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    if let Some(why) = e["refused"].as_str() {
                        println!("    refused: {why}");
                    }
                    if sub == "show" {
                        for f in e["files"].as_array().into_iter().flatten() {
                            println!("    {}", f.as_str().unwrap_or(""));
                        }
                    }
                }
            }
        }
        "project" => {
            let sub = a.pos().unwrap_or_else(|| {
                die("project what? reload, rename, problems, fix, answer or facts")
            });
            if sub == "facts" {
                // What the owner has told a project (#5060): list, or remove one.
                let opt = a.opt("--project");
                let first = a.pos();
                if first.as_deref() == Some("remove") {
                    let project = opt.or_else(|| a.pos()).unwrap_or_else(|| {
                        die("which project? mason project facts remove PROJECT ID")
                    });
                    let id: u64 = a
                        .pos()
                        .and_then(|v| v.trim_start_matches('#').parse().ok())
                        .unwrap_or_else(|| die("which fact? its number (mason project facts)"));
                    finish(&a);
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/projects/{project}/facts/remove"),
                        Some(&json!({"id": id})),
                    ));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!("{project}: removed fact #{id}");
                    return;
                }
                let project = opt
                    .or(first)
                    .unwrap_or_else(|| die("which project? mason project facts NAME"));
                finish(&a);
                act_as_owner();
                let r = or_die(d.call("GET", &format!("/projects/{project}/facts"), None));
                if json_out {
                    return println!("{r:#}");
                }
                let rows = r["facts"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    println!("{project}: no facts");
                }
                for f in &rows {
                    println!(
                        "#{:<4} {}  (asked: {}; from {})",
                        f["id"],
                        f["text"].as_str().unwrap_or(""),
                        f["question"].as_str().unwrap_or(""),
                        f["who"].as_str().unwrap_or("?"),
                    );
                }
                return;
            }
            if sub == "problems" {
                // Every red problem of a project and who is on it (task 3290).
                let project = a
                    .opt("--project")
                    .or_else(|| a.pos())
                    .unwrap_or_else(|| die("which project? mason project problems NAME"));
                finish(&a);
                let r = or_die(d.call("GET", "/views/projects", None));
                let card = r["cards"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|c| c["project"] == project.as_str())
                    .unwrap_or_else(|| die(&format!("no project {project}")));
                let rows = card["health"]["problems"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if json_out {
                    return println!("{:#}", json!({"project": project, "problems": rows}));
                }
                if rows.is_empty() {
                    println!("{project}: no red problems");
                }
                for p in &rows {
                    let line = p["fixLine"].as_str().unwrap_or("");
                    println!(
                        "{:<15} {:<10} {}{}",
                        p["kind"].as_str().unwrap_or("?"),
                        p["fixState"].as_str().unwrap_or("none"),
                        p["line"].as_str().unwrap_or(""),
                        if line.is_empty() {
                            String::new()
                        } else {
                            format!(" ({line})")
                        }
                    );
                }
                return;
            }
            if sub == "fix" {
                // The Fix button: a strong-tier diagnosis of one red problem (task 3292).
                let project = a
                    .pos()
                    .unwrap_or_else(|| die("which project? mason project fix PROJECT KEY"));
                let key = a
                    .pos()
                    .unwrap_or_else(|| die("which problem? mason project fix PROJECT KEY (see `mason project problems`)"));
                finish(&a);
                let r = or_die(d.call(
                    "POST",
                    &format!("/projects/{project}/problems/{key}/diagnose"),
                    None,
                ));
                if json_out {
                    return println!("{r:#}");
                }
                println!("{project}: diagnosing {key}");
                return;
            }
            if sub == "answer" {
                // Answer a project problem's card: an option, and for a code change its route.
                let route = a.opt("--route");
                let context = a.opt("--context");
                let project = a.pos().unwrap_or_else(|| {
                    die("which project? mason project answer PROJECT KEY OPTION")
                });
                let key = a.pos().unwrap_or_else(|| {
                    die("which problem? mason project answer PROJECT KEY OPTION")
                });
                let option = a
                    .pos()
                    .unwrap_or_else(|| die("which option? its number on the card, from 1"));
                finish(&a);
                if let Some(r) = &route {
                    if !["tasks", "deep", "strong"].contains(&r.as_str()) {
                        die("--route is tasks, deep or strong");
                    }
                }
                let r = or_die(d.call(
                    "POST",
                    &format!("/projects/{project}/problems/{key}/answer"),
                    Some(&json!({"option": option, "route": route, "context": context})),
                ));
                if json_out {
                    return println!("{r:#}");
                }
                println!("{project}: {}", r["said"].as_str().unwrap_or("done"));
                return;
            }
            if sub == "rename" {
                let yes = a.flag("--yes") || a.flag("-y");
                let old = a
                    .pos()
                    .unwrap_or_else(|| die("rename which project? mason project rename OLD NEW"));
                let new = a
                    .pos()
                    .unwrap_or_else(|| die("rename it to what? mason project rename OLD NEW"));
                finish(&a);
                if std::env::var("MASON_AS").is_err() {
                    std::env::set_var("MASON_AS", owner_identity());
                }
                let r = or_die(d.call(
                    "POST",
                    &format!("/projects/{old}/rename"),
                    Some(&json!({"name": new, "yes": yes})),
                ));
                if json_out {
                    return println!("{r:#}");
                }
                if r["result"] == "refused" {
                    println!("Refused; nothing was changed:");
                    r["errors"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .for_each(|e| println!("  {e}"));
                    exit(1);
                }
                let done = r["result"] == "renamed";
                println!("{}", if done { "Renamed:" } else { "Would:" });
                for x in r["actions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    println!("  {x}");
                }
                let kept: Vec<&str> = r["branches_left"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if !kept.is_empty() {
                    println!("Branches still carrying the old name (left alone):");
                    kept.iter().for_each(|b| println!("  {b}"));
                }
                if done {
                    println!("{old} is now {new}; {} rows rewritten", r["rows"]);
                } else {
                    println!("Nothing was changed. Run `mason project rename {old} {new} --yes` to do it.");
                }
                return;
            }
            if sub == "test-groups" {
                let project = a
                    .opt("--project")
                    .or_else(|| a.pos())
                    .unwrap_or_else(|| die(test_groups::USAGE));
                let yes = a.flag("--yes");
                let args = std::mem::take(&mut a.rest);
                return test_groups::run(&d, &project, args, yes, json_out)
                    .unwrap_or_else(|e| die(&e));
            }
            if sub == "set" {
                let project = project_of(&mut a);
                let key = a.pos().unwrap_or_else(|| {
                    die("set which key? mason project set --project P KEY VALUE")
                });
                let val = a.pos().unwrap_or_else(|| {
                    die("set it to what? mason project set --project P KEY VALUE")
                });
                finish(&a);
                let v: Value = if val == "none" {
                    Value::Null
                } else {
                    serde_json::from_str(&val).unwrap_or(Value::String(val))
                };
                let r = or_die(d.call(
                    "POST",
                    &format!("/projects/{project}/settings"),
                    Some(&json!({"set": {key.clone(): v}})),
                ));
                if json_out {
                    return println!("{r:#}");
                }
                println!("{project}: {key} set; {r}");
                return;
            }
            if sub != "reload" {
                die(&format!("unknown project command {sub:?}\n\n{HELP}"));
            }
            let project = project_of(&mut a);
            finish(&a);
            let r = or_die(d.call(
                "POST",
                &format!("/projects/{project}/registration/reload"),
                None,
            ));
            if json_out {
                return println!("{r:#}");
            }
            match r["result"].as_str() {
                Some("applied") => println!(
                    "Reloaded {project}.toml; changed: {}. The next step run of every task uses it; a step already running keeps what it started with",
                    r["changed"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Some("refused") => {
                    println!("Refused; the current registration keeps running:");
                    r["errors"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .for_each(|e| println!("  {e}"));
                    exit(1);
                }
                _ => println!("Nothing changed"),
            }
            if r["credentials_cleared"].as_bool() == Some(true) {
                println!("The git-credentials alert for {project} is cleared");
            }
        }
        "definition" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("definition what? check, dry-run, show or reload"));
            let project = project_of(&mut a);
            finish(&a);
            match sub.as_str() {
                "show" => {
                    let r = or_die(d.call("GET", &format!("/projects/{project}/definition"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!(
                        "definition {} (from {}), start `{}`{}",
                        &r["hash"].as_str().unwrap_or("")
                            [..12.min(r["hash"].as_str().unwrap_or("").len())],
                        r["origin"].as_str().unwrap_or("?"),
                        r["start"].as_str().unwrap_or("?"),
                        r["explored_entry"]
                            .as_str()
                            .map(|e| format!(", skipping exploring starts at `{e}`"))
                            .unwrap_or_default()
                    );
                    for s in r["steps"].as_array().into_iter().flatten() {
                        let next = s["next"]
                            .as_array()
                            .map(|n| {
                                n.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default();
                        let red = s["on_red"]
                            .as_str()
                            .map(|r| {
                                format!("   on red back to `{r}` ({} rounds)", s["max_rounds"])
                            })
                            .unwrap_or_default();
                        println!(
                            "  {:<12} {:<9} {:<10} next: {}{red}",
                            s["name"].as_str().unwrap_or("?"),
                            s["type"].as_str().unwrap_or("?"),
                            s["category"].as_str().unwrap_or("?"),
                            if next.is_empty() {
                                "(ends)".into()
                            } else {
                                next
                            }
                        );
                    }
                    if let Some(errs) = r["error"].as_array() {
                        println!("\nthe latest edit was REFUSED, and the definition above keeps running:");
                        errs.iter()
                            .filter_map(Value::as_str)
                            .for_each(|e| println!("  {e}"));
                    }
                }
                "reload" => {
                    let r = or_die(d.call("POST", &format!("/projects/{project}/reload"), None));
                    match r["result"].as_str() {
                        Some("applied") => println!(
                            "Applied {} ({}); tasks admitted from now on use it",
                            &r["hash"].as_str().unwrap_or("")
                                [..12.min(r["hash"].as_str().unwrap_or("").len())],
                            r["origin"].as_str().unwrap_or("")
                        ),
                        Some("refused") => {
                            println!("Refused; the current definition keeps running:");
                            r["errors"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .for_each(|e| println!("  {e}"));
                            exit(1);
                        }
                        _ => println!("Nothing changed"),
                    }
                }
                other => die(&format!("unknown definition command {other:?}\n\n{HELP}")),
            }
        }
        "config" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("config what? show, set, unset or list"));
            match sub.as_str() {
                "show" => {
                    let project = project_of(&mut a);
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/projects/{project}/config"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!(
                        "settings for {project} (definition {})",
                        &r["definition"].as_str().unwrap_or("")
                            [..12.min(r["definition"].as_str().unwrap_or("").len())]
                    );
                    for s in r["steps"].as_array().into_iter().flatten() {
                        println!(
                            "  {} ({})",
                            s["step"].as_str().unwrap_or("?"),
                            s["type"].as_str().unwrap_or("?")
                        );
                        for k in [
                            "tier",
                            "level",
                            "model",
                            "effort",
                            "budget",
                            "max_rounds",
                            "command",
                            "build",
                        ] {
                            if let Some(v) = s[k]["value"].as_str() {
                                println!(
                                    "      {k:<11} {v}   <- {}",
                                    s[k]["from"].as_str().unwrap_or("?")
                                );
                            }
                        }
                    }
                    if let Some(list) = r["places"].as_array().filter(|l| !l.is_empty()) {
                        println!("  where suites run");
                        for p in list {
                            println!(
                                "      {:<19} {}   <- {}",
                                p["suite"].as_str().unwrap_or("?"),
                                p["text"].as_str().unwrap_or("?"),
                                p["from"].as_str().unwrap_or("?")
                            );
                        }
                    }
                    // Settings of the project file itself (timeouts, idle rules, the stall
                    // watcher): not part of the definition, so not in the steps above.
                    let file = &r["project_file"];
                    if let Some(list) = file["settings"].as_array() {
                        println!("  project file ({})", file["path"].as_str().unwrap_or("?"));
                        for s in list {
                            println!(
                                "      {:<19} {}",
                                s["key"].as_str().unwrap_or("?"),
                                s["value"].as_str().unwrap_or("?")
                            );
                        }
                    }
                }
                "set" => {
                    let secs = a
                        .opt("--for")
                        .map(|v| {
                            mason_definition::model::parse_duration(&v).unwrap_or_else(|| {
                                die(&format!("`{v}` is not a duration; use forms like 2h, 30m"))
                            })
                        })
                        .unwrap_or_else(|| {
                            die("a runtime override must expire: say how long with --for 2h")
                        });
                    let owner = a
                        .opt("--owner")
                        .or_else(|| std::env::var("USER").ok())
                        .unwrap_or_else(|| "owner".into());
                    let project = project_of(&mut a);
                    let key = a
                        .pos()
                        .unwrap_or_else(|| die("which setting? e.g. step.develop.model"));
                    let value = a.pos().unwrap_or_else(|| die("which value?"));
                    finish(&a);
                    or_die(d.call("POST", &format!("/projects/{project}/overrides"), Some(&json!({"key": key, "value": value, "owner": owner, "expires_in_s": secs.as_secs()}))));
                    println!(
                        "{project}: {key} = {value}, by {owner}, for {}s",
                        secs.as_secs()
                    );
                }
                "unset" => {
                    let project = project_of(&mut a);
                    let key = a.pos().unwrap_or_else(|| die("which setting?"));
                    finish(&a);
                    let r = or_die(d.call(
                        "POST",
                        &format!("/projects/{project}/overrides/remove"),
                        Some(&json!({"key": key})),
                    ));
                    println!("Removed {} override(s) of {key}", r["removed"]);
                }
                "list" => {
                    let project = project_of(&mut a);
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/projects/{project}/overrides"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let list = r["overrides"].as_array().cloned().unwrap_or_default();
                    if list.is_empty() {
                        println!("no runtime overrides in force");
                    }
                    for o in list {
                        println!(
                            "{} = {}   by {}, expires at {}",
                            o["key"].as_str().unwrap_or("?"),
                            o["value"].as_str().unwrap_or("?"),
                            o["owner"].as_str().unwrap_or("?"),
                            o["expires_at"]
                        );
                    }
                }
                other => die(&format!("unknown config command {other:?}\n\n{HELP}")),
            }
        }
        "testing-pause" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("testing-pause start | status | end"));
            let project = project_of(&mut a);
            let path = format!("/projects/{project}/testing-pause");
            let r = match sub.as_str() {
                "start" => {
                    let scope = a.opt("--scope").unwrap_or_else(|| "landing".into());
                    let set = a
                        .opt("--set")
                        .unwrap_or_else(|| "waiting".into())
                        .replace('-', "_");
                    let tasks: Vec<u64> =
                        a.opt("--tasks")
                            .map(|v| {
                                v.split(',')
                                    .map(|t| {
                                        t.trim().trim_start_matches('#').parse().unwrap_or_else(
                                            |_| die(&format!("{t:?} is not a task id")),
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                    let hours: u64 = a
                        .opt("--hours")
                        .map(|v| {
                            v.parse()
                                .unwrap_or_else(|_| die("--hours is a number 1 to 24"))
                        })
                        .unwrap_or(24);
                    let reason = own_reason(&mut a);
                    finish(&a);
                    act_as_owner();
                    or_die(d.call(
                        "POST",
                        &path,
                        Some(&json!({"scope": scope, "set": set, "task_ids": tasks,
                                     "hours": hours, "reason": reason})),
                    ))
                }
                "status" => {
                    finish(&a);
                    or_die(d.call("GET", &path, None))
                }
                "end" => {
                    finish(&a);
                    act_as_owner();
                    or_die(d.call("DELETE", &path, None))
                }
                other => die(&format!(
                    "unknown testing-pause command {other:?}\n\n{HELP}"
                )),
            };
            if json_out {
                return println!("{r:#}");
            }
            println!("{}", testing_pause_text(&project, &r));
        }
        "express" => {
            let sub = a.pos().unwrap_or_else(|| die("express on | off | status"));
            let project = project_of(&mut a);
            let path = format!("/projects/{project}/testing-pause");
            let r = match sub.as_str() {
                "on" => {
                    let hours: u64 = a
                        .opt("--hours")
                        .map(|v| {
                            v.parse()
                                .unwrap_or_else(|_| die("--hours is a number 1 to 24"))
                        })
                        .unwrap_or(24);
                    let reason = own_reason(&mut a);
                    finish(&a);
                    act_as_owner();
                    or_die(d.call(
                        "POST",
                        &path,
                        Some(&json!({"scope": "landing", "set": "until_empty",
                                     "hours": hours, "reason": reason})),
                    ))
                }
                "status" => {
                    finish(&a);
                    or_die(d.call("GET", &path, None))
                }
                "off" => {
                    finish(&a);
                    act_as_owner();
                    or_die(d.call("DELETE", &path, None))
                }
                other => die(&format!("unknown express command {other:?}\n\n{HELP}")),
            };
            if json_out {
                return println!("{r:#}");
            }
            match r["line"].as_str() {
                Some(l) if r["state"] == "on" => println!(
                    "{project}: {l} (set {}, scope {})",
                    r["set"].as_str().unwrap_or("?"),
                    r["scope"].as_str().unwrap_or("?")
                ),
                _ => println!("{}", testing_pause_text(&project, &r)),
            }
        }
        "approve-protected-always" => {
            // Owner only: allow protected-file changes in a project for a while (#2496).
            let project = project_of(&mut a);
            let off = a.flag("--off");
            let until_off = a.flag("--until-off");
            let status = a.flag("--status");
            let hours = a
                .opt("--for")
                .map(|v| standing_hours(&v).unwrap_or_else(|e| die(&e)));
            finish(&a);
            let path = format!("/projects/{project}/standing-approval");
            let modes = [off, until_off, status, hours.is_some()];
            if modes.iter().filter(|m| **m).count() != 1 {
                die("approve-protected-always takes one of --for 4h, --until-off, --off or --status");
            }
            let r = if status {
                or_die(d.call("GET", &path, None))
            } else if off {
                act_as_owner();
                or_die(d.call("DELETE", &path, None))
            } else {
                act_as_owner();
                or_die(d.call("POST", &path, Some(&json!({"hours": hours}))))
            };
            if json_out {
                return println!("{r:#}");
            }
            println!("{}", standing_text(&project, &r, now_ms()));
        }
        "pause" => match a.pos().as_deref() {
            Some("list") => {
                finish(&a);
                let r = or_die(d.call("GET", "/pauses", None));
                if json_out {
                    return println!("{r:#}");
                }
                let list = r["pauses"].as_array().cloned().unwrap_or_default();
                if list.is_empty() {
                    println!("nothing is paused");
                }
                for p in list {
                    println!(
                        "{} for {}, by {}, until {}",
                        p["mode"].as_str().unwrap_or("?"),
                        if p["project"].as_str().unwrap_or("").is_empty() {
                            "everything"
                        } else {
                            p["project"].as_str().unwrap_or("")
                        },
                        p["owner"].as_str().unwrap_or("?"),
                        ago_until(p["expires_at"].as_u64().unwrap_or(0), now_ms())
                    );
                }
                if let Some(l) = r["last_lift"].as_object() {
                    println!(
                        "lifted {} by {} via {}",
                        local_clock(l["at"].as_u64().unwrap_or(0)),
                        l["who"].as_str().unwrap_or("?"),
                        l["via"].as_str().unwrap_or("?")
                    );
                }
            }
            first => {
                // `mason pause --for 2h`: the first word was a flag, put it back.
                if let Some(f) = first {
                    a.rest.insert(0, f.to_string());
                }
                let project = a.opt("--project").unwrap_or_default();
                let mode = a.opt("--mode").unwrap_or_else(|| "all".into());
                let secs = a
                    .opt("--for")
                    .and_then(|v| mason_definition::model::parse_duration(&v))
                    .map(|d| d.as_secs())
                    .unwrap_or_else(|| die("a pause needs an expiry: --for 2h"));
                let owner = std::env::var("MASON_AS")
                    .or_else(|_| std::env::var("USER"))
                    .unwrap_or_default();
                finish(&a);
                or_die(d.call(
                    "POST",
                    "/pause",
                    Some(&json!({"project": project, "mode": mode, "for_s": secs, "owner": owner})),
                ));
                println!(
                    "Paused ({mode}) for {}, for {secs}s. `mason resume` lifts it. {}",
                    if project.is_empty() {
                        "everything"
                    } else {
                        &project
                    },
                    if mode == "all" {
                        "Running steps finish; nothing new starts."
                    } else {
                        ""
                    }
                );
            }
        },
        "provider"
            if a.peek_pos().and_then(provider_cmd::Sub::parse)
                == Some(provider_cmd::Sub::Stats) =>
        {
            a.pos();
            let days = a.opt("--days").map_or(14, |v| match v.parse::<u32>() {
                Ok(n) if n > 0 => n,
                _ => die("--days wants a positive number"),
            });
            let by_model = match a.opt("--by").as_deref() {
                None => false,
                Some("model") => true,
                Some(_) => die("--by takes model"),
            };
            let project = if by_model { a.opt("--project") } else { None };
            finish(&a);
            let r = or_die(d.call("GET", &format!("/provider/stats?days={days}"), None));
            if json_out {
                return println!("{r:#}");
            }
            if by_model {
                print!("{}", provider_groups_text(&r, project.as_deref()));
            } else {
                print!("{}", provider_stats_text(&r));
            }
        }
        // Every other daemon subcommand but `pause` and `resume`, which hold an account below.
        "provider"
            if a.peek_pos()
                .and_then(provider_cmd::Sub::parse)
                .is_some_and(|s| {
                    !matches!(s, provider_cmd::Sub::Pause | provider_cmd::Sub::Resume)
                }) =>
        {
            let rest = std::mem::take(&mut a.rest);
            match provider_cmd::run(&d, rest, json_out) {
                Ok(0) => {}
                Ok(n) => exit(n),
                Err(e) => die(&e),
            }
        }
        "account" | "provider" => {
            let sub = a.pos().unwrap_or_else(|| {
                die("provider pause <account> | provider resume <account> (or account hold|release)")
            });
            let name = a.pos().unwrap_or_else(|| die("which account?"));
            let by = std::env::var("MASON_AS")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_default();
            match sub.as_str() {
                "hold" | "pause" => {
                    let paused = sub == "pause";
                    let for_s = hold_secs(a.opt("--for")).unwrap_or_else(|e| die(&e));
                    let reason = own_reason(&mut a);
                    finish(&a);
                    let path = if paused {
                        format!("/providers/{name}/pause")
                    } else {
                        "/account/hold".to_string()
                    };
                    or_die(d.call(
                        "POST",
                        &path,
                        Some(&json!({"account": name, "for_s": for_s, "reason": reason, "by": by})),
                    ));
                    let ends = hold_ends_text(for_s, now_ms());
                    if paused {
                        println!("Paused {name} {ends}: no new session starts on it; running ones finish. `mason provider resume {name}` lifts it.");
                    } else {
                        println!("Held {name} {ends}: no new session starts on it. `mason account release {name}` lifts it.");
                    }
                }
                "release" | "resume" => {
                    finish(&a);
                    let resume = sub == "resume";
                    let path = if resume {
                        format!("/providers/{name}/resume")
                    } else {
                        "/account/release".to_string()
                    };
                    let r =
                        or_die(d.call("POST", &path, Some(&json!({"account": name, "by": by}))));
                    if resume {
                        if r["resumed"].as_bool().unwrap_or(false) {
                            println!("Resumed {name}: waiting tasks try again now.");
                        } else {
                            println!("{name} was not paused.");
                        }
                    } else if r["released"].as_bool().unwrap_or(false) {
                        println!("Released {name}: waiting tasks try again now.");
                    } else {
                        println!("{name} was not held.");
                    }
                }
                other => die(&format!("unknown account command {other:?}\n\n{HELP}")),
            }
        }
        "resume" => {
            let project = a.opt("--project").unwrap_or_default();
            let mode = a.opt("--mode").unwrap_or_default();
            finish(&a);
            let r = or_die(d.call(
                "POST",
                "/resume",
                Some(&json!({"project": project, "mode": mode})),
            ));
            println!("Lifted {} pause(s)", r["lifted"]);
        }
        "llm" => {
            let what = a.pos();
            if what.as_deref() == Some("routing") {
                let want = a.pos();
                finish(&a);
                match want {
                    None => {
                        let r = or_die(d.call("GET", "/llm/routing", None));
                        println!("{}", r["routing"].as_str().unwrap_or("?"));
                    }
                    Some(m)
                        if matches!(
                            m.as_str(),
                            "preferred-always" | "preferred-normally" | "preferred" | "balanced"
                        ) =>
                    {
                        let by = std::env::var("MASON_AS")
                            .or_else(|_| std::env::var("USER"))
                            .unwrap_or_default();
                        or_die(d.call(
                            "POST",
                            "/llm/routing",
                            Some(&json!({"routing": m, "by": by})),
                        ));
                        println!("LLM routing is now {m}; the next admission uses it.");
                    }
                    Some(_) => die("usage: mason llm routing [preferred-always|preferred-normally|preferred|balanced]"),
                }
                return;
            }
            if what.as_deref() != Some("policy") {
                die("usage: mason llm policy [speed|fiscal-restraint] | mason llm routing [preferred-always|preferred-normally|preferred|balanced]");
            }
            let want = a.pos();
            finish(&a);
            match want {
                None => {
                    let r = or_die(d.call("GET", "/llm/policy", None));
                    println!("{}", r["policy"].as_str().unwrap_or("?"));
                }
                // `spending` is the policy's old name (task 2187); what is sent is the new one.
                Some(p)
                    if matches!(
                        p.as_str(),
                        "speed" | "fiscal-restraint" | "fiscal_restraint" | "spending"
                    ) =>
                {
                    let p = if p == "speed" {
                        "speed"
                    } else {
                        "fiscal-restraint"
                    };
                    let by = std::env::var("MASON_AS")
                        .or_else(|_| std::env::var("USER"))
                        .unwrap_or_default();
                    or_die(d.call("POST", "/llm/policy", Some(&json!({"policy": p, "by": by}))));
                    println!("LLM policy is now {p}; the next admission uses it.");
                }
                Some(_) => die("usage: mason llm policy [speed|fiscal-restraint]"),
            }
        }
        "lan" => {
            let sub = a.pos();
            if !matches!(sub.as_deref(), Some("status") | Some("doctor") | None) {
                die("usage: mason lan status | mason lan doctor [--json]");
            }
            if sub.as_deref() == Some("doctor") {
                finish(&a);
                let r = or_die(d.call("GET", "/lan/doctor", None));
                if json_out {
                    println!("{r:#}");
                } else {
                    for c in r["checks"].as_array().cloned().unwrap_or_default() {
                        let mark = if c["skipped"].as_bool() == Some(true) {
                            "SKIP"
                        } else if c["ok"].as_bool() == Some(true) {
                            "ok"
                        } else {
                            "FAIL"
                        };
                        println!(
                            "{mark:<4} {}: {}",
                            c["name"].as_str().unwrap_or("?"),
                            c["detail"].as_str().unwrap_or("")
                        );
                        if let Some(f) = c["fix"].as_str().filter(|f| !f.is_empty()) {
                            println!("     fix: {f}");
                        }
                    }
                }
                if r["ok"].as_bool() != Some(true) {
                    std::process::exit(1);
                }
                return;
            }
            finish(&a);
            let r = or_die(d.call("GET", "/lan", None));
            if json_out {
                return println!("{r:#}");
            }
            if r["enabled"].as_bool() == Some(true) {
                println!(
                    "LAN access is on: port {}, fingerprint {}",
                    r["port"],
                    r["fingerprint"].as_str().unwrap_or("?")
                );
                let list = |k: &str| {
                    r[k].as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default()
                };
                println!("  hosts: {}", list("hosts"));
                println!("  listening on: {}", list("bind"));
            } else {
                println!("LAN access is off (loopback only). Turn it on with `[lan] enabled = true` in daemon.toml, or `masond --lan`.");
            }
        }
        "pair" => {
            let role = if a.flag("--viewer") {
                "viewer"
            } else {
                "owner"
            };
            finish(&a);
            let r = or_die(d.call("POST", "/pair/codes", Some(&json!({"role": role}))));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "Pairing code ({role}, valid {} s, one use): {}\n{}",
                r["expires_in_s"],
                r["code"].as_str().unwrap_or("?"),
                r["url"].as_str().unwrap_or("?")
            );
        }
        "devices" => match a.pos().as_deref() {
            Some("list") | None => {
                finish(&a);
                let r = or_die(d.call("GET", "/devices", None));
                if json_out {
                    return println!("{r:#}");
                }
                let rows = r["devices"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    println!("No devices are paired.");
                }
                for x in rows {
                    println!(
                        "#{} {:<20} {:<7} {}",
                        x["id"],
                        x["name"].as_str().unwrap_or("?"),
                        x["role"].as_str().unwrap_or("?"),
                        if x["revoked_at"].is_null() {
                            "paired"
                        } else {
                            "revoked"
                        }
                    );
                }
            }
            Some("revoke") => {
                let id: u64 = a
                    .pos()
                    .and_then(|v| v.trim_start_matches('#').parse().ok())
                    .unwrap_or_else(|| die("usage: mason devices revoke ID"));
                finish(&a);
                or_die(d.call("POST", &format!("/devices/{id}/revoke"), None));
                println!("Revoked device #{id}; its token no longer works.");
            }
            Some(other) => die(&format!("unknown devices command {other:?}\n\n{HELP}")),
        },
        "notify" => {
            match a.pos().as_deref() {
                Some("test") => {
                    let Some(channel) = a.pos() else {
                        die("mason notify test CHANNEL  (sound, speech, push, email, webhook, apns)")
                    };
                    finish(&a);
                    let r =
                        or_die(d.call("POST", "/notify/test", Some(&json!({"channel": channel}))));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!("{r}");
                }
                Some("status") | None => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/notify", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    if let Some(e) = r["error"].as_str() {
                        println!("notify.toml has a problem (defaults are in force): {e}");
                    }
                    for c in r["routing"].as_array().cloned().unwrap_or_default() {
                        let rules: Vec<String> = c["rules"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .iter()
                            .map(|x| match x["after_s"].as_u64().unwrap_or(0) {
                                0 => x["channel"].as_str().unwrap_or("?").to_string(),
                                s => format!(
                                    "{} after {} min",
                                    x["channel"].as_str().unwrap_or("?"),
                                    s / 60
                                ),
                            })
                            .collect();
                        println!(
                            "{:<16} {}",
                            c["condition"].as_str().unwrap_or("?"),
                            rules.join(", ")
                        );
                    }
                    match r["last_played"].as_u64() {
                        Some(t) => println!("last announcement played at {t} (ms since the epoch)"),
                        None => println!("no announcement has been played yet"),
                    }
                    println!(
                    "one reminder after {} min; daemon speech {}; email {}, push {}, webhook {}",
                    r["reminder_after_s"].as_u64().unwrap_or(0) / 60,
                    if r["daemon_speech"].as_bool().unwrap_or(false) { "on" } else { "off" },
                    if r["configured"]["email"].as_bool().unwrap_or(false) { "set up" } else { "not set up" },
                    if r["configured"]["push"].as_bool().unwrap_or(false) { "set up" } else { "not set up" },
                    if r["configured"]["webhook"].as_bool().unwrap_or(false) { "set up" } else { "not set up" },
                );
                    if r["reaches_without_monitor"].as_bool() == Some(false) {
                        println!("{}", mason_daemon::notify::NO_REACH_LINE);
                    }
                }
                Some(other) => die(&format!("unknown notify command {other:?}\n\n{HELP}")),
            }
        }
        "diagnosis" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("usage: mason diagnosis show|chat <id>"));
            let id = a
                .pos()
                .unwrap_or_else(|| die("which diagnosis? give its number or live key"));
            match sub.as_str() {
                "show" => {
                    let follow = a.flag("--follow");
                    finish(&a);
                    let mut after = 0u64;
                    let mut head = true;
                    loop {
                        let r =
                            or_die(d.call("GET", &format!("/diagnoses/{id}?after={after}"), None));
                        if json_out && !follow {
                            return println!("{r:#}");
                        }
                        if head {
                            head = false;
                            println!(
                                "diagnosis {} · {} · {} · task #{}\n  on {}",
                                r["id"].as_str().unwrap_or("?"),
                                r["subject"].as_str().unwrap_or("?"),
                                r["state"].as_str().unwrap_or("?"),
                                r["task"],
                                r["ran_on"].as_str().unwrap_or("?")
                            );
                        }
                        for l in r["transcript"].as_array().cloned().unwrap_or_default() {
                            after = after.max(l["id"].as_u64().unwrap_or(0));
                            println!(
                                "{:>6} {}",
                                l["kind"].as_str().unwrap_or("?"),
                                l["text"].as_str().unwrap_or("")
                            );
                        }
                        if !follow || r["running"] != true {
                            if !r["card"].is_null() {
                                println!("card: {}", r["card"]);
                            }
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                }
                "chat" => {
                    act_as_owner();
                    let access = a.opt("--access");
                    finish(&a);
                    let body = access.map_or(json!({}), |x| json!({"access": x}));
                    let r = or_die(d.call("POST", &format!("/diagnoses/{id}/chat"), Some(&body)));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!(
                        "session #{} ({})",
                        r["session"]["id"],
                        if r["session"]["created"] == true {
                            "opened"
                        } else {
                            "already open"
                        }
                    );
                }
                other => die(&format!("unknown diagnosis command {other:?}\n\n{HELP}")),
            }
        }
        "session" => {
            // The owner's identity, as `approve` takes it: this user's, unless MASON_AS says otherwise.
            act_as_owner();
            let sub = a.pos().unwrap_or_else(|| "list".into());
            let sid = |a: &mut Args| -> u64 {
                let s = a
                    .pos()
                    .unwrap_or_else(|| die("which session? give its number"));
                s.trim_start_matches('#')
                    .parse()
                    .unwrap_or_else(|_| die(&format!("{s:?} is not a session number")))
            };
            let line = |m: &Value| {
                let who = match m["role"].as_str().unwrap_or("?") {
                    "owner" => "you",
                    "agent" => "agent",
                    _ => "  ·",
                };
                println!("{who}: {}", m["text"].as_str().unwrap_or(""));
            };
            match sub.as_str() {
                "list" => {
                    let all = a.flag("--all");
                    let task = a.opt("--task");
                    finish(&a);
                    let mut path = format!("/sessions?state={}", if all { "all" } else { "open" });
                    if let Some(t) = task {
                        path.push_str(&format!("&task={}", t.trim_start_matches('#')));
                    }
                    let r = or_die(d.call("GET", &path, None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let list = r["sessions"].as_array().cloned().unwrap_or_default();
                    if list.is_empty() {
                        println!("no {}sessions", if all { "" } else { "open " });
                    }
                    for s in list {
                        println!(
                            "#{:<4} {:<8} task {} · {} turns · {} · {} ({}) {} {}",
                            s["id"],
                            s["state"].as_str().unwrap_or("?"),
                            s["task"],
                            s["turns"],
                            s["kind"].as_str().unwrap_or("?"),
                            s["account"].as_str().unwrap_or("?"),
                            s["provider"].as_str().unwrap_or("?"),
                            s["model"].as_str().filter(|m| !m.is_empty()).unwrap_or("default model"),
                            s["access"].as_str().unwrap_or("?")
                        );
                    }
                }
                "choices" => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/sessions/choices", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    for c in r["accounts"].as_array().cloned().unwrap_or_default() {
                        let list = |k: &str| {
                            c[k].as_array()
                                .map(|v| v.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
                                .unwrap_or_default()
                        };
                        println!(
                            "{} ({}) · models: {} · effort: {} · read-only: {}",
                            c["account"].as_str().unwrap_or("?"),
                            c["provider"].as_str().unwrap_or("?"),
                            list("models"),
                            list("effort_levels"),
                            if c["read_only"].as_bool() == Some(true) { "yes" } else { "no" }
                        );
                    }
                }
                "reopen" => {
                    let id = sid(&mut a);
                    finish(&a);
                    or_die(d.call("POST", &format!("/sessions/{id}/reopen"), Some(&json!({}))));
                    println!("reopened session #{id}");
                }
                "set" => {
                    let id = sid(&mut a);
                    let mut b = serde_json::Map::new();
                    for k in ["account", "model", "effort", "access"] {
                        if let Some(v) = a.opt(&format!("--{k}")) {
                            b.insert(k.into(), json!(v));
                        }
                    }
                    finish(&a);
                    if b.is_empty() {
                        die("set what? --account, --model, --effort or --access");
                    }
                    let r = or_die(d.call(
                        "POST",
                        &format!("/sessions/{id}/settings"),
                        Some(&Value::Object(b)),
                    ));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let s = &r["session"];
                    println!(
                        "session #{id}: account {} ({}), model {}, effort {}, access {}",
                        s["account"].as_str().unwrap_or("?"),
                        s["provider"].as_str().unwrap_or("?"),
                        s["model"].as_str().filter(|m| !m.is_empty()).unwrap_or("default"),
                        s["effort"].as_str().filter(|m| !m.is_empty()).unwrap_or("default"),
                        s["access"].as_str().unwrap_or("?")
                    );
                }
                "open" => {
                    let task = task_id(&mut a);
                    let confirm = a.flag("--confirm");
                    let mut b = serde_json::Map::new();
                    b.insert("confirm".into(), json!(confirm));
                    for k in ["account", "model", "effort", "access"] {
                        if let Some(v) = a.opt(&format!("--{k}")) {
                            b.insert(k.into(), json!(v));
                        }
                    }
                    finish(&a);
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{task}/owner-session"),
                        Some(&Value::Object(b)),
                    ));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!("session #{}", r["session"]["id"]);
                    if let Some(t) = r["session"]["draft"].as_str() {
                        println!("--- drafted first message ---\n{t}");
                    }
                }
                "handoff" => {
                    let print = a.flag("--print");
                    let confirm = a.flag("--confirm");
                    let id = sid(&mut a);
                    finish(&a);
                    let path = format!("/sessions/{id}/handoff");
                    let r = or_die(d.call("POST", &path, Some(&json!({"confirm": confirm}))));
                    if print {
                        return println!("{r:#}");
                    }
                    let (code, resumed) = handoff::run(&r);
                    // Only an app that opened holds the task's next step.
                    if code == 0 {
                        or_die(d.call("POST", &path, Some(&json!({"opened": true}))));
                    }
                    if json_out {
                        // The monitor reads this, with or without an app.
                        println!("{}", handoff::report(&r, code, resumed));
                    } else if code == 0 {
                        println!("Opened. `mason session done {id}` when you are finished there.");
                    }
                    exit(code);
                }
                "done" => {
                    let id = sid(&mut a);
                    finish(&a);
                    or_die(d.call("POST", &format!("/sessions/{id}/done"), Some(&json!({}))));
                    println!("session #{id} is back in MASON");
                }
                "show" => {
                    let id = sid(&mut a);
                    let after = a.opt("--after").unwrap_or_else(|| "0".into());
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/sessions/{id}?after={after}"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let s = &r["session"];
                    println!(
                        "session #{id} ({}) task {} · {} turns",
                        s["state"].as_str().unwrap_or("?"),
                        s["task"],
                        s["turns"]
                    );
                    for m in s["messages"].as_array().cloned().unwrap_or_default() {
                        line(&m);
                    }
                }
                "send" => {
                    let id = sid(&mut a);
                    let wait = !a.flag("--no-wait");
                    let answers = a.opt("--answers").map(|v| {
                        v.trim_start_matches('#')
                            .parse::<u64>()
                            .unwrap_or_else(|_| die(&format!("--answers {v:?} is not a message id")))
                    });
                    let text = a
                        .pos()
                        .unwrap_or_else(|| die("send what? text, or - for stdin"));
                    finish(&a);
                    let text = if text == "-" {
                        let mut t = String::new();
                        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut t);
                        t
                    } else {
                        text
                    };
                    let before = or_die(d.call("GET", &format!("/sessions/{id}"), None));
                    let seen = before["session"]["messages"]
                        .as_array()
                        .and_then(|m| m.last())
                        .and_then(|m| m["id"].as_u64())
                        .unwrap_or(0);
                    or_die(d.call(
                        "POST",
                        &format!("/sessions/{id}/messages"),
                        Some(&match answers {
                            Some(m) => json!({"text": text, "answers": m}),
                            None => json!({"text": text}),
                        }),
                    ));
                    if !wait {
                        return println!("sent");
                    }
                    let mut last = seen;
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        let r =
                            or_die(d.call("GET", &format!("/sessions/{id}?after={last}"), None));
                        for m in r["session"]["messages"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                        {
                            last = m["id"].as_u64().unwrap_or(last);
                            if m["role"] != "owner" {
                                line(&m);
                            }
                        }
                        if r["session"]["state"] != "working" {
                            break;
                        }
                    }
                }
                "end" => {
                    let id = sid(&mut a);
                    finish(&a);
                    or_die(d.call("POST", &format!("/sessions/{id}/end"), Some(&json!({}))));
                    println!("ended session #{id}");
                }
                "stop" => {
                    let id = sid(&mut a);
                    finish(&a);
                    let r =
                        or_die(d.call("POST", &format!("/sessions/{id}/stop"), Some(&json!({}))));
                    if r["stopped"].as_bool() == Some(true) {
                        println!("stopped the turn of session #{id}; the session stays open");
                    } else {
                        println!("session #{id} has no turn in flight");
                    }
                }
                other => die(&format!(
                    "mason session {other:?}: list, open, handoff, done, show, send, stop, end, reopen, set or choices"
                )),
            }
        }
        "health" => {
            let sub = a.pos().unwrap_or_default();
            match sub.as_str() {
                "" => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/health", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    print_health(&r);
                }
                "pipeline" => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/health/pipeline", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let list = r["findings"].as_array().cloned().unwrap_or_default();
                    if list.is_empty() {
                        println!("healthy: no findings");
                    }
                    for f in list {
                        println!(
                            "[{}] {} ({}): {}",
                            f["severity"].as_str().unwrap_or("?"),
                            f["key"].as_str().unwrap_or("?"),
                            f["category"].as_str().unwrap_or("?"),
                            f["summary"].as_str().unwrap_or("")
                        );
                        for e in f["evidence"].as_array().into_iter().flatten() {
                            println!("    {}", e.as_str().unwrap_or(""));
                        }
                    }
                    let slow = r["slow_views"]["lines"].as_array();
                    if let Some(slow) = slow.filter(|l| !l.is_empty()) {
                        println!("Slow views:");
                        for l in slow {
                            println!("    {}", l.as_str().unwrap_or(""));
                        }
                    }
                    if let Some(s) = r["session"].as_u64() {
                        println!("health session #{s} is open (mason session show {s})");
                    }
                }
                "check" => {
                    finish(&a);
                    let r = or_die(d.call("POST", "/health/check", Some(&json!({}))));
                    if json_out {
                        return println!("{r:#}");
                    }
                    match r["session"].as_u64() {
                        Some(s) => println!("started health session #{s}"),
                        None if r["fresh"].as_array().is_some_and(|f| !f.is_empty()) => {
                            println!("no session: {}", r["held_back"].as_str().unwrap_or("?"))
                        }
                        None => println!("nothing new to look at"),
                    }
                }
                "history" => {
                    let limit: usize = a.opt("--limit").and_then(|v| v.parse().ok()).unwrap_or(30);
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/health/history?limit={limit}"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    for h in r["history"].as_array().into_iter().flatten() {
                        println!(
                            "{} {:<9} {} {}",
                            h["at_ms"],
                            h["kind"].as_str().unwrap_or("?"),
                            h["key"].as_str().unwrap_or(""),
                            h["detail"].as_str().unwrap_or("")
                        );
                    }
                }
                other => die(&format!(
                    "mason health {other:?}: pipeline, check or history"
                )),
            }
        }
        "alerts" => {
            if a.peek_pos() == Some("ack") {
                a.pos();
                let Some(key) = a.pos() else {
                    die("mason alerts ack KEY")
                };
                finish(&a);
                act_as_owner();
                or_die(d.call("POST", "/alerts/ack", Some(&json!({"key": key}))));
                return println!(
                    "Acknowledged {key}: it stays listed while it is true, and stops reminding."
                );
            }
            let all = a.flag("--all");
            finish(&a);
            let r = or_die(d.call("GET", &format!("/alerts?all={}", u8::from(all)), None));
            if json_out {
                return println!("{r:#}");
            }
            let list = r["alerts"].as_array().cloned().unwrap_or_default();
            if let Some(note) = r["note"].as_str() {
                println!("note: {note}");
            }
            if list.is_empty() {
                println!("nothing needs a look");
            }
            for x in list {
                println!(
                    "{} {:<12} {}{}  [{}]",
                    if x["cleared_at"].is_null() { "!" } else { "." },
                    x["kind"].as_str().unwrap_or("?"),
                    x["text"].as_str().unwrap_or(""),
                    if x["acked_at"].is_null() {
                        ""
                    } else {
                        " (acknowledged)"
                    },
                    x["key"].as_str().unwrap_or("")
                );
                // A command to run, on a line of its own so it copies whole.
                if let Some(cmd) = x["command"].as_str().filter(|c| !c.is_empty()) {
                    println!("{cmd}");
                }
            }
        }
        "digest" => {
            let days = a.opt("--days").unwrap_or_else(|| "7".into());
            let project = a.opt("--project");
            finish(&a);
            let mut path = format!("/digest?days={days}");
            if let Some(p) = project {
                path.push_str(&format!("&project={p}"));
            }
            let mut r = or_die(d.call("GET", &path, None));
            // The daemon makes the answer on its own thread: ask again until it is ready.
            for _ in 0..120 {
                if r["computing"] != true {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
                r = or_die(d.call("GET", &path, None));
            }
            if json_out {
                return println!("{r:#}");
            }
            print_digest(&r);
        }
        "report" => {
            let days = a.opt("--days").unwrap_or_else(|| "7".into());
            let project = a.opt("--project");
            let context = match a.pos().as_deref() {
                None => false,
                Some("context") => true,
                Some(other) => {
                    eprintln!("mason report: unknown section `{other}` (only `context`)");
                    std::process::exit(2);
                }
            };
            finish(&a);
            let mut path = format!("/report?days={days}");
            if let Some(p) = project {
                path.push_str(&format!("&project={p}"));
            }
            let mut r = or_die(d.call("GET", &path, None));
            // The daemon makes the answer on its own thread: ask again until it is ready.
            for _ in 0..120 {
                if r["computing"] != true {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
                r = or_die(d.call("GET", &path, None));
            }
            if json_out {
                return println!("{r:#}");
            }
            if context {
                print_context_report(&r["context"]);
            } else {
                print_report(&r);
            }
        }
        "schedule" => {
            let sub = a.pos().unwrap_or_default();
            act_as_owner();
            match sub.as_str() {
                "list" => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/schedules", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    for s in r["schedules"].as_array().cloned().unwrap_or_default() {
                        println!(
                            "{:<28} {:<12} every {:<10} runs {:<4} {}{}{}",
                            s["name"].as_str().unwrap_or("?"),
                            s["kind"].as_str().unwrap_or("?"),
                            every_text(s["every_ms"].as_u64().unwrap_or(0)),
                            s["runs"],
                            s["last_status"].as_str().unwrap_or(""),
                            if s["follow"].is_object() {
                                s["follow"]["run"]
                                    .as_u64()
                                    .map_or(" [following]".to_string(), |r| {
                                        format!(" [following run {r}]")
                                    })
                            } else {
                                String::new()
                            },
                            s["running_for_ms"]
                                .as_u64()
                                .map_or(String::new(), |ms| format!(" [running {}]", ms_text(ms)))
                        );
                        if let Some(line) = s["full"]["line"].as_str() {
                            println!("    {line}");
                        }
                        if let Some(l) = s["runs_here_line"].as_str() {
                            println!("    {l}");
                        }
                        if let Some(l) = schedule_run::outlook_line(&s) {
                            println!("{l}");
                        }
                        print_command_run(&s["command"]);
                    }
                }
                "run" => {
                    let force = a.flag("--force");
                    let name = a
                        .pos()
                        .unwrap_or_else(|| die("usage: mason schedule run <name> [--force]"));
                    finish(&a);
                    let code = schedule_run::run(
                        &name,
                        force,
                        |method, path, body| d.call(method, path, body),
                        std::thread::sleep,
                        |line| println!("{line}"),
                    )
                    .unwrap_or_else(|e| die(&e.to_string()));
                    if code != 0 {
                        exit(code);
                    }
                }
                _ => die("usage: mason schedule list | run <name> [--force]"),
            }
        }
        "review" => {
            let sub = a.pos().unwrap_or_else(|| "status".into());
            act_as_owner();
            match sub.as_str() {
                "status" => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/review", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    print_review(&r);
                }
                "run" => {
                    finish(&a);
                    let r = or_die(d.call("POST", "/review/run", Some(&json!({}))));
                    println!("{}", r["said"].as_str().unwrap_or(""));
                }
                "set" => {
                    let mut change = serde_json::Map::new();
                    if let Some(v) = a.opt("--enabled") {
                        let on = match v.as_str() {
                            "true" | "on" | "yes" => true,
                            "false" | "off" | "no" => false,
                            _ => die("--enabled is true or false"),
                        };
                        change.insert("enabled".into(), json!(on));
                    }
                    for (flag, key) in
                        [("--at", "at"), ("--model", "model"), ("--effort", "effort")]
                    {
                        if let Some(v) = a.opt(flag) {
                            change.insert(key.into(), json!(v));
                        }
                    }
                    for (flag, key) in [
                        ("--every-days", "every_days"),
                        ("--max-proposals", "max_proposals"),
                    ] {
                        if let Some(v) = a.opt(flag) {
                            let n: i64 = v
                                .parse()
                                .unwrap_or_else(|_| die(&format!("{flag} is a whole number")));
                            change.insert(key.into(), json!(n));
                        }
                    }
                    finish(&a);
                    if change.is_empty() {
                        die("usage: mason review set [--enabled B] [--at HH:MM] [--every-days N]");
                    }
                    let r = or_die(d.call("POST", "/review", Some(&Value::Object(change))));
                    if json_out {
                        return println!("{r:#}");
                    }
                    print_review(&r);
                }
                _ => die("usage: mason review [status | run | set ...]"),
            }
        }
        "triage" => {
            let sub = a.pos().unwrap_or_default();
            act_as_owner();
            match sub.as_str() {
                "list" => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/triage", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let list = r["triage"].as_array().cloned().unwrap_or_default();
                    if list.is_empty() {
                        println!("no triage suggestions (triage is off unless a project sets [triage] enabled)");
                    }
                    for t in list {
                        println!(
                            "#{:<4} task {:<4} {:<9} {:<9} {}\n      {}: {}",
                            t["id"],
                            t["task"],
                            t["status"].as_str().unwrap_or("?"),
                            t["verdict"].as_str().unwrap_or(""),
                            t["question"].as_str().unwrap_or(""),
                            triage_did(t["action"].as_str().unwrap_or("?")),
                            t["answer"].as_str().unwrap_or("")
                        );
                    }
                }
                "review" => {
                    let id = task_id(&mut a);
                    let agree = a.flag("--agree");
                    let disagree = a.flag("--disagree");
                    finish(&a);
                    if agree == disagree {
                        die("say --agree or --disagree");
                    }
                    or_die(d.call(
                        "POST",
                        &format!("/triage/{id}/review"),
                        Some(&json!({"agree": agree})),
                    ));
                    println!(
                        "reviewed #{id}: {}",
                        if agree { "agree" } else { "disagree" }
                    );
                }
                _ => die("usage: mason triage list | review <id> (--agree | --disagree)"),
            }
        }
        "disk" => match a.pos().as_deref() {
            None => {
                finish(&a);
                let r = disk::report(
                    || d.call("GET", "/disk/worktrees", None),
                    || std::thread::sleep(Duration::from_secs(2)),
                );
                let r = or_die(r);
                if json_out {
                    return println!("{r:#}");
                }
                print!("{}", disk::report_text(&r));
            }
            Some("clean") => {
                let dry_run = a.flag("--dry-run");
                finish(&a);
                act_as_owner();
                let body = json!({"dry_run": dry_run});
                let r = or_die(d.call("POST", "/disk/clean", Some(&body)));
                if json_out {
                    return println!("{r:#}");
                }
                print!("{}", disk::clean_text(&r));
            }
            Some(other) => die(&format!("unknown disk command {other:?}\n\n{HELP}")),
        },
        "metrics" => {
            let days = a.opt("--days").unwrap_or_else(|| "0".into());
            finish(&a);
            let r = or_die(d.call("GET", &format!("/metrics?days={days}"), None));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "{} intervention(s) for {} landed task(s): {} per landed task",
                r["interventions"],
                r["landed"],
                r["per_landed"]
                    .as_f64()
                    .map_or("n/a".to_string(), |v| format!("{v:.2}"))
            );
            if let Some(k) = r["by_kind"].as_object() {
                for (kind, n) in k {
                    println!("  {kind:<16} {n}");
                }
            }
            if r["acknowledged"].as_u64().unwrap_or(0) > 0 {
                println!(
                    "  ({} question(s) acknowledged rather than asked again)",
                    r["acknowledged"]
                );
            }
            if r["refused_answers"].as_u64().unwrap_or(0) > 0 {
                println!(
                    "  ({} answer(s) refused: not the owner's identity)",
                    r["refused_answers"]
                );
            }
        }
        "update" => {
            // `status` and `ack` are words; everything else is flags for an update.
            let sub = match a.rest.first().map(String::as_str) {
                Some(w @ ("status" | "ack")) => {
                    let w = w.to_string();
                    a.rest.remove(0);
                    Some(w)
                }
                _ => None,
            };
            match sub.as_deref() {
                Some("status") => {
                    finish(&a);
                    let r = or_die(d.call("GET", "/update", None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!(
                        "running   {}",
                        r["running"]
                            .as_str()
                            .unwrap_or("(not from a runtime: a build directory)")
                    );
                    println!("current   {}", r["current"].as_str().unwrap_or("-"));
                    println!("previous  {}", r["previous"].as_str().unwrap_or("-"));
                    println!(
                        "channel   {}",
                        r["channel"].as_str().unwrap_or("(no update.toml)")
                    );
                    if r["checked_at_ms"].as_u64().unwrap_or(0) > 0 {
                        println!(
                            "latest    {}{}",
                            r["latest"].as_str().unwrap_or("-"),
                            if r["outdated"].as_bool().unwrap_or(false) {
                                format!("  (masond is {} commit(s) behind)", r["behind"])
                            } else {
                                String::new()
                            }
                        );
                    }
                    if let Some(e) = r["check_error"].as_str() {
                        println!("check     could not look for a newer version: {e}");
                    }
                    if let Some(b) = r["bad"].as_array().filter(|b| !b.is_empty()) {
                        println!(
                            "bad       {}",
                            b.iter()
                                .filter_map(|x| x.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    if let Some(al) = r["alert"].as_str() {
                        println!("ALERT     {al}  (`mason update ack` when you have seen it)");
                    }
                    println!(
                        "update    {}{}",
                        r["phase"].as_str().unwrap_or("?"),
                        r["error"]
                            .as_str()
                            .map_or(String::new(), |e| format!(": {e}"))
                    );
                    if let Some(h) = r["holding"].as_str() {
                        if r["replacing"].as_bool().unwrap_or(false) {
                            println!(
                                "replacing the built update to {h}, which waits for landing; the replacement to {} is {}",
                                r["target"].as_str().unwrap_or("?"),
                                r["phase"].as_str().unwrap_or("?")
                            );
                        } else {
                            println!("holding   the built update to {h} waits for landing");
                        }
                    }
                    if let Some(w) = r["build_where"].as_str() {
                        let secs = r["build_secs"].as_u64();
                        println!(
                            "build     {}",
                            match (w, secs) {
                                ("found", _) => "found a finished build; not built".to_string(),
                                (w, Some(s)) if w.starts_with("building") => format!("{w} ({s} s)"),
                                ("this machine", Some(s)) =>
                                    format!("built on this machine in {s} s"),
                                (w, Some(s)) => format!("built on {w} in {s} s"),
                                (w, None) if w.starts_with("building") => w.to_string(),
                                ("this machine", None) => "building on this machine".to_string(),
                                (w, None) => format!("building on {w}"),
                            }
                        );
                    }
                    if let (Some(since), Some(next)) =
                        (r["held_since_ms"].as_u64(), r["next_window_ms"].as_u64())
                    {
                        println!(
                            "held      update waiting since {} (next window {})",
                            local_clock(since),
                            local_clock(next)
                        );
                    }
                    for l in r["plan"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|l| l.as_str())
                    {
                        println!("auto      {l}");
                    }
                    if let Some(l) = r["cost_now"].as_str() {
                        println!("cost      {l}");
                    }
                    if let Some(a) = r["advice"].as_object() {
                        println!(
                            "advice    {}: {}",
                            a["advice"].as_str().unwrap_or("?"),
                            a["headline"].as_str().unwrap_or("")
                        );
                        for l in a["why"].as_str().unwrap_or("").lines() {
                            println!("          {l}");
                        }
                    }
                    for n in r["nodes"].as_array().into_iter().flatten() {
                        println!(
                            "node      {:<16} {}",
                            n["name"].as_str().unwrap_or("?"),
                            n["text"].as_str().unwrap_or("?")
                        );
                    }
                    if let Some(w) = r["waiting"].as_str().filter(|w| !w.is_empty()) {
                        println!("waiting   {w}");
                        println!("          `mason update --now` takes over at once and abandons those batches");
                    }
                }
                Some("ack") => {
                    finish(&a);
                    or_die(d.call("POST", "/update/ack", Some(&json!({}))));
                    println!("acknowledged");
                }
                _ if a.flag("--history") => {
                    let limit: usize = a.opt("--limit").and_then(|v| v.parse().ok()).unwrap_or(30);
                    finish(&a);
                    let r =
                        or_die(d.call("GET", &format!("/update/takeovers?limit={limit}"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let list = r["takeovers"].as_array().cloned().unwrap_or_default();
                    if list.is_empty() {
                        println!("no takeover recorded yet");
                    }
                    for t in list {
                        println!("{}", t["line"].as_str().unwrap_or("?"));
                    }
                }
                _ if a.rest.iter().any(|w| w == "--show") => {
                    let Some(n) = a
                        .opt("--show")
                        .and_then(|v| v.trim_start_matches('#').parse::<u64>().ok())
                    else {
                        die("mason update --show N: the number of a takeover from `mason update --history`")
                    };
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/update/takeovers/{n}"), None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    for l in r["lines"].as_array().into_iter().flatten() {
                        println!("{}", l.as_str().unwrap_or(""));
                    }
                }
                _ => {
                    // `mason update [--channel C | --sha S] [--rollback] [--check] [--now]`
                    let channel = a.opt("--channel");
                    let sha = a.opt("--sha");
                    let rollback = a.flag("--rollback");
                    // Allow a move to a runtime that cannot read the live database.
                    let restore = a.flag("--restore");
                    let check = a.flag("--check");
                    // Take over at once, abandoning any landing batch still running.
                    let now = a.flag("--now");
                    // Ask as a follower would: the gap between updates applies.
                    let auto = a.flag("--auto");
                    finish(&a);
                    let mut body = json!({"rollback": rollback, "restore": restore, "check": check, "now": now, "auto": auto});
                    if let Some(c) = channel {
                        body["channel"] = json!(c);
                    }
                    if let Some(s) = sha {
                        body["sha"] = json!(s);
                    }
                    let started = or_die(d.call("POST", "/update", Some(&body)));
                    // An update was already waiting for landing: this request replaces it.
                    if let Some(r) = started["replaces"].as_str() {
                        println!("{r}");
                        println!("`mason update status` shows the replacement being built");
                        return;
                    }
                    // Follow it until it finishes, or the daemon is replaced.
                    let (mut shown, mut seen_down) = (0usize, false);
                    // The daemon logs "taking over" just before it execs, and its log does not
                    // survive the exec: a poll may never see that line.
                    let mut said_takeover = false;
                    // The runtime running when the update began; another one at the end took over.
                    // (`None` until the first answer; an inner `None` is a build directory.)
                    let mut first_running: Option<Option<String>> = None;
                    let mut target: Option<String> = None;
                    // The daemon's own estimate of a takeover's downtime (30 s until it tells);
                    // the env override wins.
                    let env_patience: Option<u64> = std::env::var("MASON_UPDATE_WAIT_S")
                        .ok()
                        .and_then(|v| v.parse().ok());
                    let mut expected_s: u64 = 30;
                    let mut down_since: Option<std::time::Instant> = None;
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(7800);
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        if std::time::Instant::now() > end {
                            die("gave up waiting after two hours");
                        }
                        let Ok(r) = d.call("GET", "/update", None) else {
                            seen_down = true; // the daemon is being replaced
                            let since = *down_since.get_or_insert_with(std::time::Instant::now);
                            let patience = env_patience.unwrap_or(expected_s + expected_s / 2);
                            if since.elapsed().as_secs() > patience {
                                die("the daemon went away while taking over and has not come back. If the new build is crashing it is rolled back by itself after three crashes; `mason update status` shows where things stand once a daemon answers");
                            }
                            continue;
                        };
                        down_since = None;
                        if let Some(ms) = r["expected_downtime_ms"].as_u64() {
                            expected_s = ms.div_ceil(1000);
                        }
                        if first_running.is_none() {
                            first_running = Some(r["running"].as_str().map(str::to_string));
                        }
                        let log: Vec<&str> = r["log"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|l| l.as_str())
                            .collect();
                        // A daemon that took over starts a new log.
                        if log.len() < shown {
                            shown = 0;
                        }
                        for l in log.iter().skip(shown) {
                            println!("  {l}");
                            said_takeover |= l.starts_with("taking over");
                            shown += 1;
                        }
                        if let Some(t) = r["target"].as_str() {
                            target = Some(t.to_string());
                        }
                        let phase = r["phase"].as_str().unwrap_or("").to_string();
                        if phase == "failed" {
                            die(&format!(
                                "the update failed, and the running daemon is unchanged: {}",
                                r["error"].as_str().unwrap_or("")
                            ));
                        }
                        // Done when it is idle and either only checking, or the new runtime is the
                        // one that was being built (a restarted daemon has forgotten the target).
                        if phase == "idle"
                            && (check
                                || (target.is_some() && r["running"].as_str() == target.as_deref()))
                        {
                            let running = r["running"].as_str().unwrap_or("(a build directory)");
                            let changed = first_running
                                .as_ref()
                                .is_some_and(|f| f.as_deref() != r["running"].as_str());
                            if !check && !said_takeover && (changed || seen_down) {
                                println!(
                                    "  taking over: {running} took over; step hosts keep running"
                                );
                            }
                            println!("running {running}");
                            break;
                        }
                    }
                }
            }
        }
        "proposals" if a.peek_pos() == Some("held") => {
            let _ = a.pos();
            if a.peek_pos() == Some("drop") {
                let _ = a.pos();
                let id = a
                    .pos()
                    .and_then(|x| x.trim_start_matches("#H").parse::<u64>().ok())
                    .unwrap_or_else(|| die("usage: mason proposals held drop <id>"));
                finish(&a);
                let r = or_die(d.call(
                    "POST",
                    &format!("/proposals/held/{id}/drop"),
                    Some(&json!({})),
                ));
                return println!(
                    "{}",
                    if r["dropped"].as_bool().unwrap_or(false) {
                        "dropped"
                    } else {
                        "no such held proposal"
                    }
                );
            }
            finish(&a);
            let r = or_die(d.call("GET", "/proposals/held", None));
            if json_out {
                return println!("{r:#}");
            }
            let list = r["held"].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("no held proposals");
            }
            for p in list {
                println!(
                    "#H{:<4} seen {:<3} {:<7} {}\n      {}",
                    p["id"],
                    p["count"],
                    p["source"].as_str().unwrap_or("?"),
                    p["title"].as_str().unwrap_or(""),
                    p["reason"].as_str().unwrap_or("")
                );
                let by: Vec<String> = p["reporters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| format!("#{t}"))
                    .collect();
                if !by.is_empty() {
                    println!("      reported by {}", by.join(" "));
                }
            }
        }
        "proposals" => {
            let open = a.flag("--open");
            finish(&a);
            let r = or_die(d.call(
                "GET",
                if open {
                    "/proposals?open=1"
                } else {
                    "/proposals"
                },
                None,
            ));
            if json_out {
                return println!("{r:#}");
            }
            let list = r["proposals"].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("no proposals");
            }
            for p in list {
                println!(
                    "#{:<4} {:<9} {:<8} {:<7} {:<9} {}\n      {}",
                    p["task"],
                    p["state"].as_str().unwrap_or("?"),
                    p["source"].as_str().unwrap_or("?"),
                    p["severity"].as_str().unwrap_or("?"),
                    p["route"].as_str().unwrap_or("?"),
                    p["title"].as_str().unwrap_or(""),
                    p["project"].as_str().unwrap_or("")
                );
            }
        }
        "proposal" => {
            let sub = a.pos().unwrap_or_default();
            act_as_owner();
            match sub.as_str() {
                "show" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    let p = or_die(d.call("GET", &format!("/proposals/{id}"), None));
                    if json_out {
                        return println!("{p:#}");
                    }
                    println!(
                        "#{id} {} ({}, {}, routed to {})",
                        p["title"].as_str().unwrap_or(""),
                        p["source"].as_str().unwrap_or(""),
                        p["severity"].as_str().unwrap_or(""),
                        p["route"].as_str().unwrap_or("")
                    );
                    println!(
                        "state: {}   publish: {}",
                        p["state"].as_str().unwrap_or(""),
                        p["publish_state"].as_str().unwrap_or("")
                    );
                    if let Some(rule) = p["decided_by"].as_str().filter(|r| !r.is_empty()) {
                        println!("decided by: {rule}");
                    }
                    println!(
                        "\n{}\n\nEvidence:\n{}",
                        p["body"].as_str().unwrap_or(""),
                        p["evidence"].as_str().unwrap_or("(none)")
                    );
                    if !p["branch"].as_str().unwrap_or("").is_empty() {
                        println!(
                            "\nbranch {} ({} access){}",
                            p["branch"].as_str().unwrap_or(""),
                            p["access"].as_str().unwrap_or(""),
                            p["pr"].as_u64().map_or(String::new(), |n| format!(
                                ", upstream pull request #{n} ({})",
                                p["pr_state"].as_str().unwrap_or("")
                            ))
                        );
                    }
                }
                "approve" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    or_die(d.call(
                        "POST",
                        &format!("/proposals/{id}/approve"),
                        Some(&json!({})),
                    ));
                    println!("Approved proposal #{id}");
                }
                "send-back" => {
                    let id = task_id(&mut a);
                    let message = a.opt("--message");
                    finish(&a);
                    act_as_owner();
                    // Without --message the reviewer's concerns are the feedback.
                    let t = or_die(d.call("GET", &format!("/tasks/{id}"), None));
                    let message = message.unwrap_or_else(|| send_back_message(&t["review"]));
                    let mut body = json!({"message": message});
                    if let Some(run) = t["last_run"].as_u64() {
                        body["seen"] = json!(run);
                    }
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/retry"), Some(&body)));
                    println!(
                        "Sent task #{id} back to {} with the reviewer's concerns",
                        r["to"].as_str().unwrap_or("developing")
                    );
                }
                "reject" => {
                    let id = task_id(&mut a);
                    let reason = Some(own_reason(&mut a))
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| "no reason given".into());
                    finish(&a);
                    or_die(d.call(
                        "POST",
                        &format!("/proposals/{id}/reject"),
                        Some(&json!({"reason": reason})),
                    ));
                    println!("Rejected proposal #{id}");
                }
                "edit" => {
                    let id = task_id(&mut a);
                    let mut body = json!({});
                    for k in ["title", "body", "evidence"] {
                        if let Some(v) = a.opt(&format!("--{k}")) {
                            body[k] = json!(v);
                        }
                    }
                    finish(&a);
                    if body.as_object().is_some_and(|o| o.is_empty()) {
                        die("change something: --title, --body or --evidence");
                    }
                    or_die(d.call("POST", &format!("/proposals/{id}/edit"), Some(&body)));
                    println!("Edited proposal #{id}");
                }
                "file" => {
                    let task = a.opt("--task").map(|t| {
                        t.trim_start_matches('#')
                            .parse::<u64>()
                            .unwrap_or_else(|_| die("--task is a task number"))
                    });
                    let project = a.opt("--project");
                    let blocks = a.flag("--blocks");
                    let (title, body, evidence) =
                        (a.opt("--title"), a.opt("--body"), a.opt("--evidence"));
                    finish(&a);
                    let r = or_die(d.call(
                        "POST",
                        "/proposals",
                        Some(&json!({"task": task, "project": project, "title": title, "body": body, "evidence": evidence, "blocks_task": blocks})),
                    ));
                    println!(
                        "Filed #{} in {} ({}), {}",
                        r["task"],
                        r["project"].as_str().unwrap_or("?"),
                        r["route"].as_str().unwrap_or("?"),
                        if r["proposed"].as_bool().unwrap_or(true) {
                            "waiting for you"
                        } else {
                            "queued"
                        }
                    );
                }
                "publish" => {
                    let id = task_id(&mut a);
                    let (preview, confirm) = (a.flag("--preview"), a.flag("--confirm"));
                    finish(&a);
                    if preview == confirm {
                        die("say --preview (show what would be sent) or --confirm (send it)");
                    }
                    let r = or_die(d.call(
                        "POST",
                        &format!("/proposals/{id}/publish"),
                        Some(&json!({"confirm": confirm})),
                    ));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!(
                        "{}\n\n{}\n",
                        r["title"].as_str().unwrap_or(""),
                        r["body"].as_str().unwrap_or("")
                    );
                    println!(
                        "head {} -> base {}; {} redaction(s); attachments: none",
                        r["head"].as_str().unwrap_or(""),
                        r["base"].as_str().unwrap_or(""),
                        r["redactions"]
                    );
                    for f in r["files"].as_array().into_iter().flatten() {
                        println!("  changes {}", f.as_str().unwrap_or(""));
                    }
                    if let Some(b) = r["blocked"].as_str() {
                        println!("NOT PUBLISHABLE: {b}");
                    } else if confirm {
                        println!("Opened pull request #{} upstream", r["pr"]);
                    } else {
                        println!("Nothing has been sent. To send exactly this: mason proposal publish {id} --confirm");
                    }
                }
                "poll" => {
                    finish(&a);
                    or_die(d.call("POST", "/proposals/poll", Some(&json!({}))));
                    println!("Looked at the upstream pull requests");
                }
                _ => die(&format!("unknown proposal command {sub:?}\n\n{HELP}")),
            }
        }
        "improve" => {
            let project = a.opt("--project");
            let text = a
                .pos()
                .unwrap_or_else(|| die("say what to improve: mason improve \"<text>\""));
            finish(&a);
            act_as_owner();
            let project = project.unwrap_or_else(|| {
                let r = or_die(d.call("GET", "/self", None));
                r["projects"]
                    .as_array()
                    .and_then(|l| l.first())
                    .and_then(|p| p["project"].as_str())
                    .map(String::from)
                    .unwrap_or_else(|| die("no project is MASON's own (a project file with a [self] section makes it so)"))
            });
            let r = or_die(d.call(
                "POST",
                &format!("/projects/{project}/improve"),
                Some(&json!({"text": text})),
            ));
            if json_out {
                return println!("{r:#}");
            }
            println!(
                "Filed #{} in {project}: branch {} ({} access)",
                r["task"],
                r["branch"].as_str().unwrap_or("?"),
                r["access"].as_str().unwrap_or("?")
            );
        }
        "self" => {
            finish(&a);
            let r = or_die(d.call("GET", "/self", None));
            if json_out {
                return println!("{r:#}");
            }
            let list = r["projects"].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!(
                    "no project is MASON's own (a project file with a [self] section makes it so)"
                );
            }
            for p in list {
                let held = p["held"].as_u64().unwrap_or(0);
                let held = if held > 0 {
                    format!(" ({held} held behind others, not counted)")
                } else {
                    String::new()
                };
                println!(
                    "{}: {}/{} open{} ({} of yours open, not limited), {} of {} this week ({} of yours not counted), {} of {} agent steps in {} h ({} of yours not counted){}",
                    p["project"].as_str().unwrap_or("?"),
                    p["open"],
                    p["max_open"],
                    held,
                    p["yours_open"].as_u64().unwrap_or(0),
                    p["week"],
                    p["per_week"],
                    p["yours_not_counted"].as_u64().unwrap_or(0),
                    p["steps"],
                    p["max_steps"],
                    p["period_h"],
                    p["yours_steps"].as_u64().unwrap_or(0),
                    p["blocked"]
                        .as_str()
                        .map_or(String::new(), |b| format!("\n  filing is blocked: {b}"))
                );
            }
            if r["reviews"].is_object() {
                for l in review_summary_lines(&r["reviews"]) {
                    println!("{l}");
                }
            }
            for h in r["holds"].as_array().into_iter().flatten() {
                let head = h["head"].as_str().unwrap_or("");
                println!(
                    "task #{:<4} {}{}: {}",
                    h["task"],
                    if h["approved_by"].is_null() {
                        "WAITING FOR YOU"
                    } else {
                        "approved"
                    },
                    if head.is_empty() {
                        String::new()
                    } else {
                        format!(" at {}", head.get(..10).unwrap_or(head))
                    },
                    h["reasons"].as_str().unwrap_or("")
                );
            }
        }
        "usage" => {
            let account = a.opt("--account");
            finish(&a);
            let mut r = or_die(d.call("GET", "/usage", None));
            if let Some(acc) = &account {
                let keep: Vec<Value> = r["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["name"].as_str() == Some(acc.as_str()))
                    .cloned()
                    .collect();
                if keep.is_empty() {
                    die(&format!("no account named {acc}"));
                }
                r["providers"] = Value::Array(keep);
                r["topBar"] = Value::Array(
                    r["topBar"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|l| {
                            l.as_str()
                                .is_some_and(|l| l.starts_with(&format!("{acc} ")))
                        })
                        .cloned()
                        .collect(),
                );
            }
            if json_out {
                return println!("{r:#}");
            }
            print!("{}", usage_text(&r));
        }
        "landing" if a.rest.first().map(String::as_str) == Some("abandon") => {
            a.rest.remove(0);
            let batch: u64 = a
                .pos()
                .and_then(|x| x.trim_start_matches('#').parse().ok())
                .unwrap_or_else(|| die("usage: mason landing abandon <batch> --reason R"));
            let reason = own_reason(&mut a);
            if reason.trim().is_empty() {
                die("usage: mason landing abandon <batch> --reason R (a reason is required)");
            }
            std::env::set_var("MASON_REASON", &reason);
            finish(&a);
            let r = or_die(d.call(
                "POST",
                &format!("/batches/{batch}/abandon"),
                Some(&json!({"reason": reason})),
            ));
            if json_out {
                return println!("{r:#}");
            }
            println!("{}", r["note"].as_str().unwrap_or("abandoned"));
        }
        "landing" if a.rest.first().map(String::as_str) == Some("lift-post-land") => {
            a.rest.remove(0);
            let project = project_of(&mut a);
            let reason = own_reason(&mut a);
            if reason.trim().is_empty() {
                die("usage: mason landing lift-post-land --project P --reason R (a reason is required)");
            }
            finish(&a);
            act_as_owner();
            let r = or_die(d.call(
                "POST",
                &format!("/projects/{project}/landing/lift-post-land"),
                Some(&lift_post_land_body(&reason)),
            ));
            if json_out {
                return println!("{r:#}");
            }
            println!("{project}: post-land hold lifted");
        }
        "landing" => {
            let close = a.rest.iter().any(|x| x == "close-window");
            let conflicts = a.flag("--conflicts");
            let verbose = a.flag("--verbose");
            if close {
                // Owner only: stop waiting for the batch window; the next group forms now and
                // lands the normal way (suites, no override, no debt).
                a.pos();
                let project = project_of(&mut a);
                finish(&a);
                act_as_owner();
                let r = or_die(d.call(
                    "POST",
                    &format!("/projects/{project}/landing/close-window"),
                    Some(&json!({})),
                ));
                if json_out {
                    return println!("{r:#}");
                }
                let tasks: Vec<String> = r["tasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t.as_u64().map(|t| format!("#{t}")))
                    .collect();
                println!("window closed: {} form a batch now", tasks.join(" "));
                return;
            }
            finish(&a);
            let r = or_die(d.call("GET", "/landing", None));
            if json_out {
                return println!("{r:#}");
            }
            if conflicts {
                for p in r["projects"].as_array().into_iter().flatten() {
                    for l in conflict_graph_lines(p) {
                        println!("{l}");
                    }
                }
                return;
            }
            if let Some(l) = r["drain"].as_str() {
                println!("{l}");
            }
            for p in r["projects"].as_array().into_iter().flatten() {
                let c = &p["config"];
                if let Some(e) = c["error"].as_str() {
                    println!("{}: {e}", p["project"].as_str().unwrap_or("?"));
                    continue;
                }
                println!(
                    "{}: {} (window {}s, max {}, {} at once); {} queued, {} landing, queue idle {} s",
                    p["project"].as_str().unwrap_or("?"),
                    c["mode"].as_str().unwrap_or("?"),
                    c["window_s"],
                    c["max_size"],
                    c["parallel"],
                    p["queued"].as_array().map_or(0, Vec::len),
                    p["running_batches"],
                    p["queue_idle_ms"].as_u64().unwrap_or(0) / 1000
                );
                if let Some(l) = p["pause"]["text"].as_str() {
                    println!("  {l}");
                }
                if let Some(n) = p["in_base_marked"].as_u64().filter(|n| *n > 0) {
                    println!("  {n} marked landed: already on the base");
                }
                for w in c["ignored"].as_array().into_iter().flatten() {
                    println!("  warning: {}", w.as_str().unwrap_or("?"));
                }
                if let Some(l) = p["express"].as_str() {
                    println!("  {l}");
                }
                if let Some(l) = p["combined"].as_str() {
                    println!("  {l}");
                }
                if let Some(l) = p["unproven"].as_str() {
                    println!("  {l}");
                }
                for l in develop_red_lines(p, verbose) {
                    println!("  {l}");
                }
                if let Some(l) = p["goes_on"].as_str() {
                    println!("  {l}");
                }

                for l in landing_queue_eta_lines(p) {
                    println!("  {l}");
                }
                // Why a waiting task waits: its conflicts and difficulty (#2826).
                for c in p["conflict_lines"].as_array().into_iter().flatten() {
                    println!(
                        "  #{} waits: {}",
                        c["task"],
                        c["line"].as_str().unwrap_or("")
                    );
                }
                let queued = p["queued"].as_array().map_or(0, Vec::len);
                let moving: Vec<String> = p["collecting_for"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t.as_u64().map(|t| format!("#{t}")))
                    .collect();
                if queued > 0 && p["running_batches"].as_u64().unwrap_or(0) == 0 {
                    if p["update_hold"].as_bool().unwrap_or(false) {
                        println!("  not forming: held for the masond update (see above)");
                    } else if moving.is_empty() {
                        println!("  forming now: nothing else is moving");
                    } else {
                        println!(
                            "  collecting for {} s while {} still moving",
                            p["queue_idle_ms"].as_u64().unwrap_or(0) / 1000,
                            moving.join(", ")
                        );
                    }
                }
            }
            for f in r["freezes"].as_array().into_iter().flatten() {
                // A fix that is over without landing holds nothing: say so.
                let dead = f["fix_task_state"].as_str() == Some("canceled");
                println!(
                    "FROZEN {}: {} (fix: task #{}{})",
                    f["project"].as_str().unwrap_or("?"),
                    f["reason"].as_str().unwrap_or(""),
                    f["fix_task"],
                    if dead {
                        " (canceled) \u{2014} waiting for a new fix"
                    } else {
                        ""
                    }
                );
            }
            for b in r["batches"].as_array().into_iter().flatten().take(15) {
                println!(
                    "batch #{:<3} {:<10} tasks [{}] landed [{}] parked [{}] {}",
                    b["id"],
                    b["phase"].as_str().unwrap_or("?"),
                    b["tasks"].as_str().unwrap_or(""),
                    b["landed"].as_str().unwrap_or(""),
                    b["parked"].as_str().unwrap_or(""),
                    b["note"].as_str().unwrap_or("")
                );
                // How the batch was chosen, and what it holds out (#2826).
                if let Some(n) = b["plan_note"].as_str().filter(|n| !n.is_empty()) {
                    println!("    plan: {n}");
                }
                // Land now pressed on a member: from the click until the batch lands or gives the
                // task back (#2536). Times are UTC.
                if let Some(at) = b["land_now_at"].as_u64() {
                    let m = at / 60_000 % (24 * 60);
                    println!(
                        "    Land now pressed at {:02}:{:02} UTC; the batch is {}",
                        m / 60,
                        m % 60,
                        match b["suites"]
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|l| l.as_str())
                        {
                            Some(l) => format!("now: {l}"),
                            None => format!("in phase {}", b["phase"].as_str().unwrap_or("?")),
                        }
                    );
                }
                // The canonical landing step it is in, and for how long (#2657), or how it ended.
                if let Some(l) = landing_step_line(b) {
                    println!("    {l}");
                }
                for l in landing_step_progress(b) {
                    println!("      {l}");
                }
                // When it lands if green, and what a red round adds (#3010).
                if let Some(l) = landing_eta_line(b) {
                    println!("    {l}");
                }
                // What a promoting batch is doing: merging, re-checking after develop moved,
                // pushing (#2183).
                if let Some(p) = b["promote"].as_str() {
                    println!("    {p}");
                }
                // What its suites are doing now (s1444).
                for line in b["suites"].as_array().into_iter().flatten() {
                    println!("    {}", line.as_str().unwrap_or(""));
                }
                // What looks wrong with it: a count past the whole suite, a split (#2258).
                if let Some(w) = b["warning"].as_str().filter(|w| !w.is_empty()) {
                    // A step the batch is stuck in says so in its own words (#2659).
                    if b["stuck_step"].as_str().is_some_and(|s| !s.is_empty()) {
                        println!("    {w}");
                    } else {
                        println!("    warning: {w}");
                    }
                }
                // The repair session live, or what it left, and the round's rungs (s2959).
                for key in ["fix_line", "rung_line"] {
                    if let Some(l) = b[key].as_str().filter(|l| !l.is_empty()) {
                        println!("    {l}");
                    }
                }
                for line in batch_red_tests::lines(b) {
                    println!("    {line}");
                }
                for line in phases::batch_lines(b) {
                    println!("    {line}");
                }
                // Where each of the batch's runs went, with its link when it went to GitHub (#702).
                let prefix = format!("b{}-", b["id"]);
                for run in r["runs"].as_array().into_iter().flatten() {
                    let id = run["id"].as_str().unwrap_or("");
                    if id.starts_with(&prefix)
                        && !b["suite_runs"].as_array().into_iter().flatten().any(|r| {
                            r["suite"] == run["suite"]
                                && r["round"]
                                    .as_str()
                                    .is_some_and(|round| id.starts_with(&format!("{round}-")))
                        })
                    {
                        println!(
                            "    {} ({id}): {}",
                            run["suite"].as_str().unwrap_or("?"),
                            run["where"].as_str().unwrap_or("?")
                        );
                    }
                }
                // Every live GitHub piece of the batch, each with its link (#2663).
                for l in b["github_links"].as_array().into_iter().flatten() {
                    println!(
                        "    GitHub {}: {}",
                        l["label"].as_str().unwrap_or("?"),
                        l["url"].as_str().unwrap_or("")
                    );
                }
                if b["ci"].is_object() {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |t| t.as_millis() as u64);
                    println!("    {}", batch_ci::ci_line(&b["ci"], now));
                }
            }
        }
        "debt" => match a.pos().as_deref() {
            Some("list") | None => {
                let all = a.flag("--all");
                let project = a.opt("--project").unwrap_or_default();
                finish(&a);
                let r = or_die(d.call(
                    "GET",
                    &format!("/debts?open={}&project={project}", u8::from(!all)),
                    None,
                ));
                if json_out {
                    return println!("{r:#}");
                }
                let list = r["debts"].as_array().cloned().unwrap_or_default();
                if let Some(b) = r["budget"].as_str() {
                    println!("debt budget: {b}");
                }
                if list.is_empty() {
                    println!("no debts");
                }
                for x in list {
                    println!(
                        "#{:<3} task #{:<4} {:<22} {}{}  {}",
                        x["id"],
                        x["task"],
                        x["scope"].as_str().unwrap_or("?"),
                        x["status"].as_str().unwrap_or("?"),
                        if x["deferred"].as_bool().unwrap_or(false) {
                            " (deferred)"
                        } else {
                            ""
                        },
                        x["reason"].as_str().unwrap_or("")
                    );
                    if let Some(st) = x["state"].as_str().filter(|h| !h.is_empty()) {
                        println!(
                            "      {st}: {}",
                            x["state_why"].as_str().unwrap_or_default()
                        );
                    }
                    if x["no_effect"] == json!(true) {
                        println!("      no effect: only a skip of the test step is honoured");
                    }
                    if let Some(t) = x["repay_task"].as_u64() {
                        println!("      repay task: #{t}");
                    }
                    if let Some(how) = x["how"].as_str().filter(|h| !h.is_empty()) {
                        println!("      paid: {how}");
                    }
                }
            }
            Some("run") => {
                let id: u64 = a
                    .pos()
                    .and_then(|s| s.trim_start_matches('#').parse().ok())
                    .unwrap_or_else(|| die("which debt? give its number"));
                finish(&a);
                let r = or_die(d.call("POST", &format!("/debts/{id}/run"), None));
                let (line, code) = debt_run_report(id, &r);
                println!("{line}");
                if code != 0 {
                    exit(code);
                }
            }
            Some("waive") => {
                let id: u64 = a
                    .pos()
                    .and_then(|s| s.trim_start_matches('#').parse().ok())
                    .unwrap_or_else(|| die("which debt? give its number"));
                // `--reason` is global: it is already in the environment.
                let reason = std::env::var("MASON_REASON")
                    .ok()
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or_else(|| die("a waiver needs a reason: --reason \"why\""));
                finish(&a);
                // Writing a debt off is the owner's act: say who.
                act_as_owner();
                let r = or_die(d.call(
                    "POST",
                    &format!("/debts/{id}/waive"),
                    Some(&json!({"reason": reason})),
                ));
                if json_out {
                    return println!("{r:#}");
                }
                println!(
                    "debt #{id} waived by {}",
                    r["by"].as_str().unwrap_or("the owner")
                );
            }
            Some(other) => die(&format!("unknown debt command {other:?}\n\n{HELP}")),
        },
        "quarantine" => match a.pos().as_deref() {
            Some("list") | None => {
                finish(&a);
                let r = or_die(d.call("GET", "/quarantine", None));
                if json_out {
                    return println!("{r:#}");
                }
                let list = r["quarantined"].as_array().cloned().unwrap_or_default();
                let ledger = r["ledger"].as_array().cloned().unwrap_or_default();
                if list.is_empty() && ledger.is_empty() {
                    println!("nothing is quarantined");
                }
                for x in ledger {
                    println!(
                        "{} :: {}   known red ({}), fix {}, since {}, last seen {}{}{}",
                        x["suite"].as_str().unwrap_or("?"),
                        x["test"].as_str().unwrap_or("?"),
                        x["source"].as_str().unwrap_or("?"),
                        x["fix_task"]
                            .as_u64()
                            .map_or("none".to_string(), |n| format!("task #{n}")),
                        ago(x["since"].as_u64().unwrap_or(0)),
                        ago(x["last_seen_ms"].as_u64().unwrap_or(0)),
                        x["note"]
                            .as_str()
                            .filter(|n| !n.is_empty())
                            .map_or(String::new(), |n| format!("   {n}")),
                        if x["fix_landed"].as_bool().unwrap_or(false) {
                            "   [fix landed, re-run owed]"
                        } else {
                            ""
                        }
                    );
                }
                for x in list {
                    println!(
                        "{} :: {}   owner {}, expires {}   {}",
                        x["suite"].as_str().unwrap_or("?"),
                        x["test"].as_str().unwrap_or("?"),
                        x["owner"].as_str().unwrap_or("?"),
                        ago_until(x["expires_at"].as_u64().unwrap_or(0), now_ms()),
                        x["reason"].as_str().unwrap_or("")
                    );
                }
                for x in r["candidates"].as_array().into_iter().flatten() {
                    println!(
                        "candidate: {} :: {} flaked 3 or more times this week",
                        x["suite"].as_str().unwrap_or("?"),
                        x["test"].as_str().unwrap_or("?")
                    );
                }
            }
            Some("add") => {
                let owner = a
                    .opt("--owner")
                    .unwrap_or_else(|| die("a quarantine needs an owner: --owner NAME"));
                let days: u64 = a
                    .opt("--days")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| die("a quarantine needs an expiry: --days N"));
                let reason = own_reason(&mut a);
                if !reason.is_empty() {
                    std::env::set_var("MASON_REASON", &reason);
                }
                let suite = a.pos().unwrap_or_else(|| die("which suite?"));
                let test = a.pos().unwrap_or_else(|| die("which test?"));
                finish(&a);
                or_die(d.call(
                    "POST",
                    "/quarantine",
                    Some(&json!({"suite": suite, "test": test, "owner": owner, "days": days, "reason": reason})),
                ));
                println!("Quarantined {suite} :: {test} for {days} day(s), owned by {owner}");
            }
            Some("rerun") => {
                let project = a
                    .opt("--project")
                    .unwrap_or_else(|| die("which project? --project P"));
                finish(&a);
                let r = or_die(d.call(
                    "POST",
                    "/quarantine/rerun",
                    Some(&json!({"project": project})),
                ));
                println!("Started the re-runs of tasks {}", r["started"]);
            }
            Some("remove") => {
                let suite = a.pos().unwrap_or_else(|| die("which suite?"));
                let test = a.pos().unwrap_or_else(|| die("which test?"));
                finish(&a);
                let r = or_die(d.call(
                    "POST",
                    "/quarantine/remove",
                    Some(&json!({"suite": suite, "test": test})),
                ));
                println!("Removed {} quarantine(s)", r["removed"]);
            }
            Some(other) => die(&format!("unknown quarantine command {other:?}\n\n{HELP}")),
        },
        "hosts" => {
            finish(&a);
            let s = or_die(d.call("GET", "/status", None));
            if json_out {
                return println!("{:#}", s["hosts"]);
            }
            for l in hosts::lines(&s["hosts"]) {
                println!("{l}");
            }
        }
        "status" => {
            let watch = a.flag("--watch") || a.flag("-w");
            finish(&a);
            if watch {
                // Every running step's progress, as it is pushed.
                or_die(progress::watch(&d, None, json_out).map_err(CallError::Io));
                return;
            }
            let s = or_die(d.call("GET", "/status", None));
            if json_out {
                return println!("{s:#}");
            }
            println!(
                "masond pid {}, up {}s, event log at seq {}",
                s["pid"], s["uptime_s"], s["seq"]
            );
            let counts: Vec<String> = s["tasks"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, n)| n.as_u64().unwrap_or(0) > 0)
                .map(|(k, n)| format!("{n} {k}"))
                .collect();
            if let Some(st) = s["stuck"].as_object() {
                let n = st["tasks_waiting"].as_u64().unwrap_or(0);
                println!(
                    "STUCK: no new compile or agent session can start: disk has {} GB free, floor {} GB; {n} task{} waiting",
                    st["free_mb"].as_u64().unwrap_or(0) / 1024,
                    st["floor_mb"].as_u64().unwrap_or(0) / 1024,
                    if n == 1 { "" } else { "s" }
                );
            }
            println!(
                "tasks: {}",
                if counts.is_empty() {
                    "none".into()
                } else {
                    counts.join(", ")
                }
            );
            for g in s["git_spawns"].as_array().into_iter().flatten().take(3) {
                println!(
                    "git spawns/min: {} {}",
                    g["per_minute"].as_u64().unwrap_or(0),
                    g["at"].as_str().unwrap_or("?")
                );
            }
            for g in s["http_calls"].as_array().into_iter().flatten().take(3) {
                println!(
                    "http calls/min: {} {}",
                    g["per_minute"].as_u64().unwrap_or(0),
                    g["at"].as_str().unwrap_or("?")
                );
            }
            if let Some(l) = s["debt_budget"].as_str() {
                println!("debt budget: {l}");
            }
            if let Some(l) = s["update_wait"].as_str() {
                println!("update: {l}");
            }
            if let Some(l) = s["narrowing"].as_str() {
                println!("{l}");
            }
            for p in s["places"].as_array().into_iter().flatten() {
                println!(
                    "where: #{} {} {}: {}",
                    p["task"].as_u64().unwrap_or(0),
                    p["kind"].as_str().unwrap_or("?"),
                    p["name"].as_str().unwrap_or("?"),
                    p["why"].as_str().unwrap_or("?")
                );
            }
            println!(
                "running: {} job(s) of {} allowed, {} step host(s)",
                s["jobs"], s["max_concurrent"], s["step_hosts_running"]
            );
            if let Ok(r) = d.call("GET", "/resources", None) {
                for l in resources::outside_lines(&r, r["now_ms"].as_u64().unwrap_or(0)) {
                    println!("other pipeline: {l}");
                }
            }
            if let Some(l) = agents_line(&s) {
                println!("agents: {l}");
            }
            for a in s["active"].as_array().into_iter().flatten() {
                println!(
                    "active: #{} {} on {}{}",
                    a["task"],
                    a["step"].as_str().unwrap_or("?"),
                    a["display"].as_str().unwrap_or("?"),
                    match a["state"].as_str() {
                        Some("working") => " (working)".to_string(),
                        Some("waiting_check" | "waiting_slot") if a["summary"].is_string() => {
                            format!(" ({})", a["summary"].as_str().unwrap_or(""))
                        }
                        Some("waiting_check") => format!(
                            " (waiting on a check {})",
                            match a["where"].as_str().unwrap_or("") {
                                "github" => "on GitHub".to_string(),
                                w => match w.strip_prefix("node:") {
                                    Some(n) => format!("on node {n}"),
                                    None => "here".to_string(),
                                },
                            }
                        ),
                        Some("waiting_slot") => format!(
                            " (waiting for {})",
                            a["resource"].as_str().unwrap_or("a slot")
                        ),
                        _ => String::new(),
                    }
                );
            }
            if let Some(l) = github_line(&s["remote"]) {
                println!("on GitHub: {l}");
            }
            println!(
                "projects: {}",
                s["projects"].as_array().map_or(String::new(), |p| p
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "))
            );
            for (name, p) in s["pools"].as_object().into_iter().flatten() {
                println!(
                    "pool {name}: {} queued of {} ({} threads)",
                    p["queued"], p["queue_capacity"], p["threads"]
                );
            }
            for (name, r) in s["readers"].as_object().into_iter().flatten() {
                println!(
                    "readers {name}: {} of {} in use, {} waiting",
                    r["in_use"], r["connections"], r["waiting"]
                );
            }
            let stalls = s["event_loop_stalls"].as_u64().unwrap_or(0);
            if stalls > 0 {
                println!(
                    "event loop stalls: {stalls} (worst {} ms)",
                    s["worst_stall_ms"]
                );
            }
            if s["bugs"].as_u64().unwrap_or(0) > 0 {
                println!("bugs filed by the daemon: {}", s["bugs"]);
            }
            if let Some(n) = s["thread_panics"]["count"].as_u64().filter(|n| *n > 0) {
                println!(
                    "THREAD PANICS: {n} (last: {})",
                    s["thread_panics"]["last"].as_str().unwrap_or("?")
                );
            }
            for (name, w) in s["ci_watch"].as_object().into_iter().flatten() {
                print_ci_watch(name, w);
            }
            for r in s["ci_runs"].as_array().into_iter().flatten() {
                println!(
                    "scheduled CI run in flight: {} {} (waiting for {})",
                    r["name"].as_str().unwrap_or("?"),
                    r["run"]
                        .as_u64()
                        .map_or("(run not listed yet)".to_string(), |n| format!("run {n}")),
                    r["waiting_for"].as_str().unwrap_or("?")
                );
            }
            for (name, v) in s["verdicts"].as_object().into_iter().flatten() {
                println!("{name}: {}", v["line"].as_str().unwrap_or("?"));
            }
            for f in s["full_tests"].as_array().into_iter().flatten() {
                println!(
                    "{}/{}: {}",
                    f["project"].as_str().unwrap_or("?"),
                    f["schedule"].as_str().unwrap_or("?"),
                    f["line"].as_str().unwrap_or("?")
                );
            }
            for p in s["definitions"].as_array().into_iter().flatten() {
                let hash = p["hash"].as_str().unwrap_or("");
                println!(
                    "definition for {}: {} ({})",
                    p["project"].as_str().unwrap_or("?"),
                    &hash[..12.min(hash.len())],
                    p["origin"].as_str().unwrap_or("?")
                );
                if let Some(errs) = p["refused"].as_array() {
                    println!("  the latest edit was REFUSED and the one above keeps running:");
                    errs.iter()
                        .filter_map(Value::as_str)
                        .for_each(|e| println!("    {e}"));
                }
            }
            let e = &s["exploring"];
            let skipped: u64 = [
                "skipped_by_flag",
                "skipped_by_clarity",
                "skipped_by_classifier",
            ]
            .iter()
            .map(|k| e[k].as_u64().unwrap_or(0))
            .sum();
            if skipped + e["explored"].as_u64().unwrap_or(0) > 0 {
                println!(
                    "exploring: {} explored, {} skipped (flag {}, clarity {}, classifier {}), {} sent back, {} explored anyway",
                    e["explored"], skipped, e["skipped_by_flag"], e["skipped_by_clarity"], e["skipped_by_classifier"], e["sent_back_to_exploring"], e["explore_anyway"]
                );
            }
        }
        "logs" => {
            let id = task_id(&mut a);
            let follow = a.flag("--follow") || a.flag("-f");
            finish(&a);
            let mut offset = 0u64;
            loop {
                let r = or_die(d.call("GET", &format!("/tasks/{id}/logs?offset={offset}"), None));
                print!("{}", r["text"].as_str().unwrap_or_default());
                offset = r["next"].as_u64().unwrap_or(offset);
                if !follow {
                    break;
                }
                let t = or_die(d.call("GET", &format!("/tasks/{id}"), None));
                if matches!(t["state"].as_str(), Some("landed" | "failed" | "canceled")) {
                    let r =
                        or_die(d.call("GET", &format!("/tasks/{id}/logs?offset={offset}"), None));
                    print!("{}", r["text"].as_str().unwrap_or_default());
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        "task" => {
            let sub = a
                .pos()
                .unwrap_or_else(|| die("task what? add, list, show, cancel or retry"));
            match sub.as_str() {
                "add" => {
                    let body = if let Some(b) = a.opt("--body") {
                        if b == "-" {
                            let mut s = String::new();
                            let _ = std::io::stdin().read_to_string(&mut s);
                            s
                        } else {
                            b
                        }
                    } else if let Some(f) = a.opt("--body-file") {
                        std::fs::read_to_string(&f)
                            .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}")))
                    } else {
                        String::new()
                    };
                    let project = a.opt("--project");
                    let priority = a.opt("--priority").unwrap_or_else(|| "normal".into());
                    let proposed = a.flag("--proposed");
                    let explored = a.flag("--explored");
                    let strict_after = a.flag("--strict-after");
                    let after: Vec<u64> = a
                        .opt("--after")
                        .map(|v| {
                            v.split(',')
                                .map(|x| {
                                    x.trim()
                                        .trim_start_matches('#')
                                        .parse::<u64>()
                                        .unwrap_or_else(|_| {
                                            die(&format!(
                                                "--after takes task ids like 3,4, not {x:?}"
                                            ))
                                        })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let owner_action: Option<Value> = a.opt("--owner-action").map(|f| {
                        let text = std::fs::read_to_string(&f)
                            .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}")));
                        serde_json::from_str(&text).unwrap_or_else(|e| {
                            die(&format!("{f} is not JSON (a list of items): {e}"))
                        })
                    });
                    let testing = a.opt("--testing");
                    let testing_override = a.flag("--testing-override");
                    if let Some(w) = &testing {
                        if let Err(e) = mason_core::testing_level::TestingLevel::parse(w) {
                            die(&format!("--testing: {e}"));
                        }
                    } else if testing_override {
                        die("--testing-override needs --testing none|smoke|medium|full");
                    }
                    let run_on = a.opt("--run-on");
                    if let Some(r) = &run_on {
                        if !matches!(
                            r.as_str(),
                            "github" | "local" | "remote" | "favor-local" | "favor-remote"
                        ) {
                            die("--run-on takes local, remote, favor-local or favor-remote (leave it out to follow the project or global mode)");
                        }
                    }
                    let mut attach = vec![];
                    while let Some(f) = a.opt("--attach") {
                        attach.push(f);
                    }
                    let title = a.pos().unwrap_or_else(|| {
                        die("give the task a title: mason task add \"Fix the thing\"")
                    });
                    finish(&a);
                    // Every file is read and checked before anything is filed.
                    let files = read_attachments(&attach);
                    let project = project.unwrap_or_else(|| {
                        let s = or_die(d.call("GET", "/status", None));
                        let ps: Vec<String> = s["projects"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect();
                        match ps.as_slice() {
                            [one] => one.clone(),
                            [] => die("no projects are configured (see `mason doctor`)"),
                            many => die(&format!(
                                "which project? use --project with one of: {}",
                                many.join(", ")
                            )),
                        }
                    });
                    let mut req = json!({"project": project, "title": title, "after": after,
                                         "summary": body});
                    if let Some(items) = &owner_action {
                        req["owner_action"] = items.clone();
                    }
                    let r = if owner_action.is_some() {
                        or_die(d.call("POST", "/tasks", Some(&req)))
                    } else {
                        or_die(d.call("POST", "/tasks", Some(&json!({"project": project, "title": title, "body": body, "priority": priority, "proposed": proposed, "explored": explored, "after": after, "run_on": run_on, "strict_after": strict_after, "testing": testing, "testing_override": testing_override, "hold_for_attachments": !files.is_empty()}))))
                    };
                    let id = r["task"].as_u64().unwrap_or(0);
                    for (i, (name, bytes)) in files.iter().enumerate() {
                        // The last one releases the task the daemon held back for them.
                        if let Err(e) = upload(&d, id, name, bytes, i + 1 == files.len()) {
                            let then = if owner_action.is_some() {
                                String::new()
                            } else {
                                format!(" It is left proposed: attach the rest with `mason task attach {id} FILE`, then `mason task approve {id}`.")
                            };
                            die(&format!(
                                "filed task #{id}, but {name:?} was not stored: {e}.{then}"
                            ));
                        }
                    }
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!("Filed task #{} in {project}", r["task"]);
                    for (name, _) in &files {
                        println!("attached {name}");
                    }
                    if let Some(w) = r["warning"].as_str() {
                        println!("warning: {w}");
                    }
                    if testing.is_none() {
                        println!("testing: medium (default); say --testing none|smoke|medium|full");
                    }
                }
                "list" => {
                    let state = a.opt("--state");
                    let pending = a.flag("--pending-issues");
                    finish(&a);
                    if pending {
                        let r = or_die(d.call("GET", "/pending-issues", None));
                        if json_out {
                            return println!("{r:#}");
                        }
                        let list = r["pending"].as_array().cloned().unwrap_or_default();
                        if list.is_empty() {
                            println!("no issues waiting to be imported");
                        }
                        for i in list {
                            println!(
                                "{} #{}  {}\n    {}",
                                i["project"].as_str().unwrap_or("?"),
                                i["number"],
                                i["title"].as_str().unwrap_or(""),
                                i["reason"].as_str().unwrap_or("")
                            );
                        }
                        return;
                    }
                    let path = state.map_or("/tasks".to_string(), |s| format!("/tasks?state={s}"));
                    let r = or_die(d.call("GET", &path, None));
                    if json_out {
                        return println!("{r:#}");
                    }
                    let tasks = r["tasks"].as_array().cloned().unwrap_or_default();
                    if tasks.is_empty() {
                        println!("no tasks");
                    }
                    for t in tasks {
                        println!("{}", row(&t));
                    }
                }
                "show" => {
                    let id = task_id(&mut a);
                    let watch = a.flag("--watch") || a.flag("-w");
                    let original = a.flag("--original");
                    let edits = a.flag("--edits");
                    let edits_run = a.opt("--run");
                    finish(&a);
                    if edits {
                        let q = edits_run.map(|r| format!("?run={r}")).unwrap_or_default();
                        let e = or_die(d.call("GET", &format!("/tasks/{id}/edits{q}"), None));
                        if json_out {
                            return println!("{e:#}");
                        }
                        for l in mason_daemon::edits::report_lines(&e) {
                            println!("{l}");
                        }
                        return;
                    }
                    let t = or_die(d.call("GET", &format!("/tasks/{id}"), None));
                    if original {
                        match t["edited"].as_object() {
                            Some(e) => {
                                println!("#{id} {}", e["original_title"].as_str().unwrap_or(""));
                                println!("{}", e["original_body"].as_str().unwrap_or(""));
                            }
                            None => println!("Task #{id} has not been edited."),
                        }
                        return;
                    }
                    if watch {
                        // What is running now, then every push, until the task is over.
                        if json_out {
                            println!("{}", t["progress"]);
                        } else {
                            println!("{}", progress::lines(&t["progress"]));
                        }
                        or_die(progress::watch(&d, Some(id), json_out).map_err(CallError::Io));
                        return;
                    }
                    if json_out {
                        return println!("{t:#}");
                    }
                    println!("#{} {}", t["id"], t["title"].as_str().unwrap_or(""));
                    println!("  project   {}", t["project"].as_str().unwrap_or("?"));
                    println!("  state     {}", t["state"].as_str().unwrap_or("?"));
                    if let Some(e) = t["edited"].as_object() {
                        let why = e["reason"].as_str().filter(|r| !r.is_empty());
                        println!(
                            "  edited    {} time(s); last by {} at {} ms{} (the text as filed: mason task show {} --original)",
                            e["count"],
                            e["who"].as_str().unwrap_or("?"),
                            e["at"],
                            why.map(|r| format!(": {r}")).unwrap_or_default(),
                            t["id"]
                        );
                    }
                    println!("  activity  {}", t["activity"].as_str().unwrap_or("?"));
                    if let Some(h) = t["landing_hold"]["text"].as_str() {
                        println!("  hold      {h}");
                    }
                    for l in review_lines(&t) {
                        println!("{l}");
                    }
                    if let Some(state) = t["force"]["state"].as_str() {
                        let head = t["force"]["head"].as_str().unwrap_or("none");
                        let left = t["force"]["left_ms"].as_u64().map_or(String::new(), |ms| {
                            format!(", {} min left", ms.div_ceil(60_000))
                        });
                        println!("  force     {state}: bound to {head}{left}");
                    }
                    if let Some(b) = t["badge"]["text"].as_str() {
                        let also = t["badge"]["also"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>())
                            .unwrap_or_default();
                        println!(
                            "  badge     [{}] {b}{}",
                            t["badge"]["level"].as_str().unwrap_or("?"),
                            if also.is_empty() {
                                String::new()
                            } else {
                                format!(" (also: {})", also.join(", "))
                            }
                        );
                    }
                    if let Some(w) = t["waits_for"]["text"].as_str() {
                        println!("  waits     {w}");
                    }
                    if let Some(w) = t["waiting_for_provider"]["text"].as_str() {
                        println!("  provider  {w}");
                        match t["waiting_for_provider"]["move_to"].as_str() {
                            Some(to) => println!(
                                "            `mason task move {}` restarts it now on {to} (or `--to <account>`)",
                                t["id"]
                            ),
                            None => println!("            no other account is accepting, so it cannot be moved now"),
                        }
                    }
                    for l in t["agent_wait"]["detail"].as_array().into_iter().flatten() {
                        println!("  waiting   {}", l.as_str().unwrap_or(""));
                    }
                    if let Some(m) = t["model"]["display"].as_str() {
                        println!("  model     {m}");
                        if let Some(w) = t["model"]["why"].as_str().filter(|w| !w.is_empty()) {
                            println!("            ({w})");
                        }
                    }
                    for l in run_lines(&t) {
                        println!("{l}");
                    }
                    for l in phases::lines(&t) {
                        println!("{l}");
                    }
                    if let Some(l) = t["run_on"]["line"].as_str() {
                        println!("  {l}");
                    }
                    if let Some(l) = t["testing"]["line"].as_str() {
                        println!("  testing   {l}");
                    }
                    if let Some(l) = t["testing"]["effective"].as_str() {
                        println!("            {l}");
                    }
                    for l in fix_cause_lines(&t) {
                        println!("  {l}");
                    }
                    if let Some(l) = hosts::running_line(&t["running_on"]) {
                        println!("  {l}");
                    }
                    for l in t["active_github"].as_array().into_iter().flatten() {
                        println!(
                            "  github    {}: {}",
                            l["label"].as_str().unwrap_or("?"),
                            l["url"].as_str().unwrap_or("")
                        );
                    }
                    for p in t["places"].as_array().into_iter().flatten() {
                        println!(
                            "  where     {} {}: {}",
                            p["kind"].as_str().unwrap_or("?"),
                            p["name"].as_str().unwrap_or("?"),
                            p["why"].as_str().unwrap_or("?")
                        );
                    }
                    if !t["progress"]["runs"].as_array().is_none_or(Vec::is_empty) {
                        for l in progress::lines(&t["progress"]).lines() {
                            println!("  progress  {l}");
                        }
                    }
                    let ids = |k: &str| {
                        t[k].as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_u64)
                            .map(|n| format!("#{n}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    if let Some(l) = t["held_line"].as_str() {
                        println!("  {l}");
                    }
                    if let Some(r) = t["revive"].as_str() {
                        println!("  revive    {r}");
                    }
                    if !ids("blocked_by").is_empty() {
                        println!("  blocked by {}", ids("blocked_by"));
                        for l in t["held_by"].as_array().into_iter().flatten() {
                            println!(
                                "    #{} {} ({})",
                                l["task"],
                                l["state"].as_str().unwrap_or("?"),
                                l["origin"].as_str().unwrap_or("?")
                            );
                        }
                    }
                    if !ids("blocks").is_empty() {
                        println!("  blocks    {}", ids("blocks"));
                    }
                    for n in t["numbers"].as_array().into_iter().flatten() {
                        println!(
                            "  number    {} {}: {}{}{}",
                            n["kind"].as_str().unwrap_or("?"),
                            n["number"],
                            n["path"].as_str().unwrap_or(""),
                            if n["source"] == "stage" {
                                " (its stage)"
                            } else {
                                ""
                            },
                            if n["released"] == true {
                                " (released, not reused)"
                            } else {
                                ""
                            }
                        );
                    }
                    if let Some(w) = t["wait"].as_str() {
                        println!("  waiting   {w}");
                    }
                    // A run waiting for a node with none to go to: why, and no estimate (#1260).
                    for w in t["node_waits"].as_array().into_iter().flatten() {
                        if let Some(w) = w.as_str() {
                            println!("  waiting   {w}");
                        }
                    }
                    for l in owner_action::lines(&t) {
                        println!("{l}");
                    }
                    if let Some(l) = t["landed"].as_str() {
                        println!("  landed    {l}");
                    }
                    if let Some(states) = t["states"].as_array().filter(|s| !s.is_empty()) {
                        println!("  states:");
                        for s in states {
                            println!(
                                "    {}  {:<16} {}",
                                local_clock(s["at"].as_u64().unwrap_or(0)),
                                s["state"].as_str().unwrap_or("?"),
                                state_span(s["ms"].as_u64().unwrap_or(0))
                            );
                        }
                    }
                    println!(
                        "  filed     {}",
                        ago(t["enqueued_at"].as_u64().unwrap_or(0))
                    );
                    println!("  branch    {}", t["branch"].as_str().unwrap_or(""));
                    println!("  worktree  {}", t["worktree"].as_str().unwrap_or(""));
                    println!("  failures  {}", t["failures"]);
                    if let Some(r) = t["route"].as_str() {
                        let why = match r {
                            "explore" => "explored first",
                            "flag" => "skipped exploring: filed as already explored",
                            "clarity" => "skipped exploring: the clarity check passed",
                            "classifier" => {
                                "skipped exploring: the project's classifier said it was clear"
                            }
                            "explore_anyway" => "explored, at the owner's request",
                            _ => r,
                        };
                        println!(
                            "  started   at {} ({why})",
                            t["steps"][0]["name"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("?")
                        );
                        if t["skipped_exploring"].as_bool().unwrap_or(false) {
                            println!(
                                "            `mason task explore-anyway {}` explores it after all",
                                t["id"]
                            );
                        }
                        if t["explore_returns"].as_u64().unwrap_or(0) > 0 {
                            println!("            the developing agent sent it back to exploring {} time(s), at no cost", t["explore_returns"]);
                        }
                    }
                    if let Some(f) = t["failure"].as_str() {
                        println!("  failed    {f}");
                        if let Some(to) = t["retry_to"].as_str() {
                            println!("  retry     goes to `{to}`");
                        }
                        if let Some(r) = t["diagnosis_ran_on"].as_str() {
                            println!("  diagnosis: {r}");
                        }
                        if t["diagnosis_running"].is_object() {
                            println!(
                                "  diagnosis running since {} ms, on {}",
                                t["diagnosis_running"]["started_ms"],
                                t["diagnosis_running"]["ran_on"].as_str().unwrap_or("?")
                            );
                        }
                        if let Some(n) = t["auto_retries"].as_u64() {
                            let next = match t["next_auto_retry_ms"].as_u64() {
                                Some(at) => {
                                    let now = t["progress"]["now_ms"].as_u64().unwrap_or(at);
                                    format!(
                                        "the next one in {}",
                                        mason_core::progress_text::duration(at.saturating_sub(now))
                                    )
                                }
                                None => "no more will be made".to_string(),
                            };
                            println!(
                                "  auto      {n} automatic retr{} in the last 24 h; {next}",
                                if n == 1 { "y" } else { "ies" }
                            );
                        }
                    }
                    for l in t["excused"].as_array().into_iter().flatten() {
                        println!("  excused   {}", l.as_str().unwrap_or(""));
                    }
                    for h in t["rule_hits"].as_array().into_iter().flatten() {
                        println!(
                            "  rule hit  run {} {}: {} `{}` on {}",
                            h["run"],
                            h["step"].as_str().unwrap_or("?"),
                            h["action"].as_str().unwrap_or("?"),
                            h["rule"].as_str().unwrap_or("?"),
                            h["path"].as_str().unwrap_or("?")
                        );
                    }
                    for l in t["host_losses"].as_array().into_iter().flatten() {
                        println!(
                            "  host lost `{}` ({}): {}",
                            l["step"].as_str().unwrap_or("?"),
                            if l["rerun"].as_bool().unwrap_or(false) {
                                "re-run once on a fresh host"
                            } else {
                                "not re-run"
                            },
                            l["detail"].as_str().unwrap_or("")
                        );
                    }
                    if let Some(c) = t["closing"]["note"].as_str() {
                        println!("  tests     {c}");
                    }
                    for l in t["review_findings"].as_array().into_iter().flatten() {
                        println!("  review    {}", l.as_str().unwrap_or(""));
                    }
                    for l in t["review_rounds"].as_array().into_iter().flatten() {
                        println!("  rounds    {}", l.as_str().unwrap_or(""));
                    }
                    for x in t["triage"].as_array().into_iter().flatten() {
                        println!(
                            "  triage    {}{}: {}",
                            x["action"].as_str().unwrap_or("?"),
                            if x["audited"].as_bool().unwrap_or(false) {
                                " (audited)"
                            } else {
                                ""
                            },
                            x["answer"].as_str().unwrap_or("")
                        );
                        if let Some(w) = x["reasoning"].as_str().filter(|w| !w.is_empty()) {
                            println!("            why: {w}");
                        }
                    }
                    for l in t["blocked"].as_array().into_iter().flatten() {
                        println!("  network   {}", l.as_str().unwrap_or(""));
                    }
                    if t["task_budget"].is_object() {
                        print_budget(t["id"].as_u64().unwrap_or(0), &t["task_budget"]);
                    }
                    for l in t["send_backs"].as_array().into_iter().flatten() {
                        println!("  send-backs {}", l.as_str().unwrap_or(""));
                    }
                    let second = &t["second_attempt"];
                    if second.is_object() {
                        let secs = |k: &str| second[k].as_u64().unwrap_or(0) / 1000;
                        let silent = match second["silent_ms"].as_u64() {
                            Some(_) => format!(", silent for {} s", secs("silent_ms")),
                            None => String::new(),
                        };
                        println!(
                            "  second attempt (run {}): {}, {} s, {} tokens{silent}",
                            second["run"],
                            second["state"].as_str().unwrap_or("?"),
                            secs("elapsed_ms"),
                            second["tokens"].as_u64().unwrap_or(0),
                        );
                    }
                    for f in t["attachments"].as_array().into_iter().flatten() {
                        println!(
                            "  attached  {} ({} bytes)",
                            f["path"].as_str().unwrap_or("?"),
                            f["bytes"]
                        );
                    }
                    for n in t["owner_notes"].as_array().into_iter().flatten() {
                        println!(
                            "  owner note ({}) {}",
                            n["step"].as_str().unwrap_or("?"),
                            n["note"].as_str().unwrap_or("")
                        );
                    }
                    for x in t["debts"].as_array().into_iter().flatten() {
                        println!(
                            "  debt #{:<3} {} {}{}",
                            x["id"],
                            x["scope"].as_str().unwrap_or("?"),
                            x["status"].as_str().unwrap_or("?"),
                            if x["deferred"].as_bool().unwrap_or(false) {
                                " (runs after landing)"
                            } else {
                                ""
                            }
                        );
                    }
                    if let Some(c) = t["card"].as_object().filter(|c| !c.is_empty()) {
                        let get = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("");
                        println!("\n  QUESTION  {}", get("ask"));
                        if !get("why").is_empty() {
                            println!("  why you   {}", get("why"));
                        }
                        for (i, o) in c
                            .get("options")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .enumerate()
                        {
                            println!(
                                "  {}.{} {}{}",
                                i + 1,
                                who_marker(o["who"].as_str().unwrap_or("")),
                                o["label"].as_str().unwrap_or(""),
                                if o["recommended"].as_bool().unwrap_or(false) {
                                    "   (recommended)"
                                } else {
                                    ""
                                }
                            );
                            for l in owner_steps_lines(o) {
                                println!("{l}");
                            }
                        }
                        println!("  other     any other text");
                        for l in c
                            .get("evidence")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                        {
                            println!("    | {}", l.as_str().unwrap_or(""));
                        }
                        if get("origin") != "agent" {
                            println!(
                                "  (this card was {} because the agent's did not fit: {})",
                                get("origin"),
                                c.get("problems")
                                    .and_then(Value::as_array)
                                    .map(|p| p
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join("; "))
                                    .unwrap_or_default()
                            );
                        }
                        if let Some(wt) = c.get("waiting").filter(|w| w.is_object()) {
                            // An agent's option may name more than one task.
                            let on = wt["tasks"].as_array().map_or_else(
                                || format!("#{}", wt["task"]),
                                |l| {
                                    l.iter()
                                        .map(|b| format!("#{b}"))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                },
                            );
                            println!(
                                "  waiting   for {on}, then option {} (drop it with `mason task answer {} --cancel-wait`)",
                                wt["option"], t["id"]
                            );
                        }
                        println!(
                            "  card      {}   (answer with `mason task answer {} <option>`)",
                            get("hash"),
                            t["id"]
                        );
                    }
                    if let Some(b) = t["body"].as_str().filter(|b| !b.trim().is_empty()) {
                        println!("\n{}", b.trim());
                    }
                    println!("\nsteps:");
                    for s in t["steps"].as_array().into_iter().flatten() {
                        println!(
                            "  run {:<3} {:<11} {:<12} attempt {}  {}{}",
                            s["run"],
                            s["step"].as_str().unwrap_or("?"),
                            s["name"].as_str().unwrap_or(""),
                            s["attempt"],
                            s["outcome"].as_str().unwrap_or("running"),
                            s["context"]["line"]
                                .as_str()
                                .map(|l| format!("  {l}"))
                                .unwrap_or_default()
                        );
                    }
                    print!("{}", mason_pipeline::ran_on_text(&t["step_providers"]));
                }
                "progress" => {
                    let id = task_id(&mut a);
                    let watch = a.flag("--watch") || a.flag("-w");
                    finish(&a);
                    let mut last = String::new();
                    loop {
                        let r = or_die(d.call("GET", &format!("/tasks/{id}/progress"), None));
                        let text = if json_out {
                            format!("{r:#}")
                        } else {
                            progress::lines(&r)
                        };
                        // A watch prints a line only when something moved.
                        if !watch || text != last {
                            println!("{text}");
                            last = text;
                        }
                        if !watch {
                            break;
                        }
                        let t = or_die(d.call("GET", &format!("/tasks/{id}"), None));
                        if matches!(t["state"].as_str(), Some("landed" | "failed" | "canceled")) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(1000));
                    }
                }
                "tick" => {
                    let id = task_id(&mut a);
                    let item = a
                        .pos()
                        .unwrap_or_else(|| die("which item? mason task tick <task> <name>"));
                    finish(&a);
                    match d.call(
                        "POST",
                        &format!("/tasks/{id}/tick"),
                        Some(&json!({"item": item})),
                    ) {
                        Ok(_) => {}
                        // The reason as the task page says it, without the HTTP status.
                        Err(CallError::Api(_, why)) => {
                            eprintln!("{}", owner_action::refusal(id, &item, &why));
                            exit(1)
                        }
                        Err(e) => die(&e.to_string()),
                    }
                    println!("Ticked {item} on task #{id}");
                    if let Ok(t) = d.call("GET", &format!("/tasks/{id}"), None) {
                        if t["state"].as_str() == Some("queued") {
                            for l in owner_action::tail(&t) {
                                println!("{l}");
                            }
                        } else {
                            println!("Task #{id} is closed: every item is done");
                        }
                    }
                }
                "untick" => {
                    let id = task_id(&mut a);
                    let item = a
                        .pos()
                        .unwrap_or_else(|| die("which item? mason task untick <task> <name>"));
                    finish(&a);
                    match d.call(
                        "POST",
                        &format!("/tasks/{id}/untick"),
                        Some(&json!({"item": item})),
                    ) {
                        Ok(_) => {}
                        Err(CallError::Api(_, why)) => {
                            eprintln!("{}", owner_action::untick_refusal(id, &item, &why));
                            exit(1)
                        }
                        Err(e) => die(&e.to_string()),
                    }
                    println!("Unticked {item} on task #{id}");
                    if let Ok(t) = d.call("GET", &format!("/tasks/{id}"), None) {
                        for l in owner_action::tail(&t) {
                            println!("{l}");
                        }
                    }
                }
                "help" => {
                    act_as_owner();
                    let id = task_id(&mut a);
                    let item = a.opt("--item");
                    let print = a.flag("--print-prompt");
                    finish(&a);
                    let mut b = json!({"print_prompt": print});
                    if let Some(i) = &item {
                        b["item"] = json!(i);
                    }
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/help"), Some(&b)));
                    if json_out {
                        return println!("{r:#}");
                    }
                    if print {
                        return println!("{}", r["prompt"].as_str().unwrap_or(""));
                    }
                    let s = &r["session"];
                    let sid = s["id"].as_u64().unwrap_or(0);
                    println!(
                        "{} #{sid}{}{}",
                        s["title"].as_str().unwrap_or("Help"),
                        item.as_deref()
                            .map_or(String::new(), |i| format!(", about {i}")),
                        if s["created"].as_bool() == Some(true) {
                            ": started"
                        } else {
                            ": already open"
                        }
                    );
                    println!("ask it:  mason session send {sid} \"<what happened>\"");
                    println!("read it: mason session show {sid}");
                }
                "cancel" => {
                    let id = task_id(&mut a);
                    let del = a.flag("--delete-branch");
                    let reason = own_reason(&mut a);
                    if !reason.is_empty() {
                        std::env::set_var("MASON_REASON", &reason);
                    }
                    finish(&a);
                    or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/cancel"),
                        Some(&json!({"delete_branch": del, "reason": reason})),
                    ));
                    println!(
                        "Cancelled task #{id}{}",
                        if del {
                            " (branch deleted)"
                        } else {
                            " (its branch is kept)"
                        }
                    );
                }
                "move" => {
                    let id = task_id(&mut a);
                    let to = a.opt("--to");
                    finish(&a);
                    let body = to.as_ref().map_or(json!({}), |t| json!({"to": t}));
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/move"), Some(&body)));
                    println!(
                        "Task #{id}: the wait is over; its step starts again on {} in the same worktree, with a note of what the earlier session did",
                        r["to"].as_str().unwrap_or("another account")
                    );
                }
                "retry" => {
                    let id = task_id(&mut a);
                    let from = a.opt("--from");
                    let restart = a.flag("--restart");
                    let message = a.opt("--message");
                    finish(&a);
                    // Restarting a running step is the owner's act: say who. An agent inside
                    // a step is not the owner.
                    if std::env::var_os("MASON_TASK").is_none()
                        && std::env::var("MASON_AS").is_err()
                    {
                        std::env::set_var("MASON_AS", owner_identity());
                    }
                    // Without --from the daemon picks: the failed step when the
                    // failure was not about the code, otherwise developing. Say
                    // which before sending.
                    // The run shown is sent back, so a second retry of the same
                    // failure is refused.
                    let t = or_die(d.call("GET", &format!("/tasks/{id}"), None));
                    if from.is_none() {
                        if let Some(to) = t["retry_to"].as_str() {
                            println!("Task #{id} will retry from `{to}`");
                        }
                    }
                    if t["step"].as_str().is_some_and(|s| s.contains("land")) {
                        println!(
                            "Task #{id} is in landing: while a batch holds it the retry is refused; from the queue, --restart takes it out"
                        );
                    }
                    let mut body = from.as_ref().map_or(json!({}), |f| json!({"to": f}));
                    if let Some(run) = t["last_run"].as_u64() {
                        body["seen"] = json!(run);
                    }
                    if restart {
                        body["restart"] = json!(true);
                    }
                    if let Some(m) = message {
                        body["message"] = json!(m);
                    }
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/retry"), Some(&body)));
                    println!(
                        "Retrying task #{id} from {}",
                        r["to"].as_str().unwrap_or("developing")
                    );
                }
                "brief" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    let r = or_die(d.call("GET", &format!("/tasks/{id}"), None));
                    if json_out {
                        return println!(
                            "{:#}",
                            json!({"recovery": r["recovery"], "recovery_brief": r["recovery_brief"]})
                        );
                    }
                    match r["recovery_brief"].as_str() {
                        Some(b) => println!("{b}"),
                        None => println!("Task #{id} has no recovery brief."),
                    }
                    if let Some(w) = r["recovery"]["why"].as_str() {
                        println!(
                            "Recovery: {} ({w})",
                            r["recovery"]["state"].as_str().unwrap_or("?")
                        );
                    }
                }
                "diagnose" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    act_as_owner();
                    or_die(d.call("POST", &format!("/tasks/{id}/diagnose"), Some(&json!({}))));
                    println!("Diagnosis of task #{id} started; see `mason task diagnosis {id}`");
                }
                "diagnosis" => {
                    let id = task_id(&mut a);
                    let what = a.pos();
                    let n = a.pos();
                    let k = (what.as_deref() == Some("option"))
                        .then(|| a.pos().and_then(|k| k.parse::<u64>().ok()))
                        .flatten();
                    finish(&a);
                    match (what.as_deref(), n.and_then(|n| n.parse::<u64>().ok())) {
                        (None, _) => {
                            let r = or_die(d.call("GET", &format!("/tasks/{id}/diagnoses"), None));
                            let rows = r.as_array().cloned().unwrap_or_default();
                            if rows.is_empty() {
                                println!("Task #{id} has no diagnosis.");
                            }
                            for row in rows {
                                println!(
                                    "#{} [{}] {}",
                                    row["id"],
                                    row["status"].as_str().unwrap_or("?"),
                                    row["text"].as_str().unwrap_or("")
                                );
                                if let Some(r) = row["ran_on"].as_str() {
                                    println!("    diagnosis: {r}");
                                }
                                if let Some(e) = row["args"]["end"].as_str() {
                                    println!(
                                        "    ended: {e} ({} refused, called {})",
                                        row["args"]["rejections"], row["args"]["tool_calls"]
                                    );
                                }
                            }
                        }
                        (Some(w @ ("apply" | "dismiss")), Some(n)) => {
                            let r = or_die(d.call(
                                "POST",
                                &format!("/tasks/{id}/diagnoses/{n}/{w}"),
                                Some(&json!({})),
                            ));
                            println!("Diagnosis #{n}: {}", r["said"].as_str().unwrap_or("done"));
                        }
                        (Some("option"), Some(n)) => {
                            let Some(k) = k else {
                                die("usage: mason task diagnosis <id> option N K")
                            };
                            act_as_owner();
                            let r = or_die(d.call(
                                "POST",
                                &format!("/tasks/{id}/diagnoses/{n}/option-{k}"),
                                Some(&json!({})),
                            ));
                            println!("Diagnosis #{n}: {}", r["said"].as_str().unwrap_or("done"));
                        }
                        _ => die("usage: mason task diagnosis <id> [apply|dismiss N|option N K]"),
                    }
                }
                "skip" => {
                    let id = task_id(&mut a);
                    let suite = a.opt("--suite");
                    let step = a.opt("--step");
                    let reason = own_reason(&mut a);
                    std::env::set_var("MASON_REASON", &reason);
                    let owner = a
                        .opt("--owner")
                        .or_else(|| std::env::var("USER").ok())
                        .unwrap_or_default();
                    let deferred = a.flag("--deferred");
                    let all = a.flag("--all");
                    finish(&a);
                    let mut body = json!({"reason": reason, "owner": owner, "deferred": deferred});
                    match (suite, step, all) {
                        (Some(s), None, false) => body["suite"] = json!(s),
                        (None, Some(s), false) => body["step"] = json!(s),
                        (None, None, true) => body["all"] = json!(true),
                        _ => die("name one suite, one step or all: --suite S, --step S or --all"),
                    }
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/skip"), Some(&body)));
                    if all {
                        println!(
                            "Task #{id} is on the fast track: the suites do not run for it through \
                             landing, but lint, the build floor and the tests its own change adds \
                             still do. Debt #{} owes the full run.",
                            r["debt"]
                        );
                    } else {
                        println!(
                            "Skipped by force. Debt #{} is open{}; its closing verdict is downgraded.",
                            r["debt"],
                            if deferred {
                                " and will run after landing"
                            } else {
                                ""
                            }
                        );
                    }
                }
                "answer" => {
                    let id = task_id(&mut a);
                    let who = a
                        .opt("--as")
                        .or_else(|| std::env::var("MASON_AS").ok())
                        .or_else(|| std::env::var("USER").ok())
                        .unwrap_or_default();
                    let card = a.opt("--card");
                    let context = a.opt("--context");
                    let steps_file = a.opt("--steps-file");
                    let after = a.opt("--after").map(|v| {
                        v.trim_start_matches('#')
                            .parse::<u64>()
                            .unwrap_or_else(|_| die("--after takes a task number"))
                    });
                    let cancel_wait = a.flag("--cancel-wait");
                    let remember = a.flag("--remember");
                    let (reason, answer) =
                        answer_words(&mut a, answer_literal).unwrap_or_else(|e| die(&e));
                    if let Some(why) = reason {
                        std::env::set_var("MASON_REASON", why);
                    }
                    if answer.is_empty() && !cancel_wait {
                        die("give the answer: an option number, or text for \"Other\"");
                    }
                    if cancel_wait {
                        let body = json!({"cancel_wait": true, "as": who});
                        let r = or_die(d.call("POST", &format!("/tasks/{id}/answer"), Some(&body)));
                        println!("Task #{id}: {}", r["answer"].as_str().unwrap_or(""));
                    } else {
                        // Without --card, answer the card as it stands now.
                        let hash = match card {
                            Some(h) => h,
                            None => {
                                let t = or_die(d.call("GET", &format!("/tasks/{id}"), None));
                                t["card"]["hash"].as_str().unwrap_or_default().to_string()
                            }
                        };
                        let mut body =
                            json!({"answer": answer_text(&answer), "hash": hash, "as": who});
                        if let Some(c) = context {
                            body["context"] = json!(c);
                        }
                        if let Some(f) = steps_file {
                            let text = std::fs::read_to_string(&f)
                                .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}")));
                            let v: Value = serde_json::from_str(&text)
                                .unwrap_or_else(|e| die(&format!("{f} is not JSON: {e}")));
                            body["steps_run"] = v;
                        }
                        if let Some(m) = after {
                            body["after"] = json!(m);
                        }
                        if remember {
                            body["remember"] = json!(true);
                        }
                        let r = or_die(d.call("POST", &format!("/tasks/{id}/answer"), Some(&body)));
                        let lead = if after.is_some() {
                            "Deferred"
                        } else {
                            "Answered"
                        };
                        println!("{lead} task #{id}: {}", r["answer"].as_str().unwrap_or(""));
                    }
                }
                "land-now" | "force" => {
                    let id = task_id(&mut a);
                    let reason = own_reason(&mut a);
                    let off = sub == "land-now" && a.flag("--off");
                    let whole = sub == "land-now" && a.flag("--batch");
                    // Passes the landing minimum; the daemon wants a reason with it.
                    let bare = sub == "land-now" && a.flag("--skip-own-tests-and-regression");
                    std::env::set_var("MASON_REASON", &reason);
                    finish(&a);
                    if off {
                        let r = or_die(d.call(
                            "POST",
                            &format!("/tasks/{id}/land-now"),
                            Some(&json!({"off": true})),
                        ));
                        println!("{}", r["note"].as_str().unwrap_or(""));
                    } else {
                        let r = or_die(d.call(
                            "POST",
                            &format!("/tasks/{id}/{sub}"),
                            Some(&json!({"reason": reason, "batch": whole, "skip_minimum": bare})),
                        ));
                        println!("{}", land_override_reply(&r));
                    }
                }
                "refresh" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    let r =
                        or_die(d.call("POST", &format!("/tasks/{id}/refresh"), Some(&json!({}))));
                    if r["tracker"] == false {
                        println!(
                            "{}",
                            r["note"].as_str().unwrap_or("the project has no tracker")
                        );
                        if let Some(c) = r["config"].as_str() {
                            println!("config: {c}");
                        }
                    } else if let Some(e) = r["error"].as_str() {
                        println!("the tracker did not answer: {e}");
                    } else {
                        println!(
                            "asked the tracker: {} imported, {} updated, {} closed, {} ignored, {} unchanged, {} waiting for a slot",
                            r["imported"], r["updated"], r["closed"], r["ignored"], r["unchanged"], r["waiting_slot"]
                        );
                    }
                }
                "open" => {
                    let id = task_id(&mut a);
                    let anyway = a.flag("--anyway");
                    finish(&a);
                    let s =
                        or_die(d.call("POST", &format!("/tasks/{id}/session"), Some(&json!({}))));
                    if !s["idle"].as_bool().unwrap_or(true) && !anyway {
                        die("the step is running; a second session would collide with it. Wait for it to be idle, or pass --anyway");
                    }
                    exit(run_session(&s));
                }
                "defer" | "undefer" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    or_die(d.call("POST", &format!("/tasks/{id}/{sub}"), None));
                    println!(
                        "Task #{id} {}",
                        if sub == "defer" {
                            "deferred"
                        } else {
                            "back in Proposed"
                        }
                    );
                }
                "approve" => {
                    let id = task_id(&mut a);
                    let priority = a.opt("--priority");
                    let explore = a.flag("--explore");
                    let split = a.flag("--split");
                    finish(&a);
                    // A change to MASON's own rules is approved by the owner's identity: this
                    // user's, unless `--as` said otherwise.
                    act_as_owner();
                    let mut body = json!({});
                    if let Some(p) = &priority {
                        body["priority"] = json!(p);
                    }
                    if explore {
                        body["explore"] = json!(true);
                    }
                    if split {
                        body["split"] = json!(true);
                    }
                    let body = (priority.is_some() || explore || split).then_some(body);
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/approve"), body.as_ref()));
                    if split {
                        let kids: Vec<String> = r["split_into"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|k| k.as_u64().map(|k| format!("#{k}")))
                            .collect();
                        println!("Task #{id} split into {}", kids.join(", "));
                    } else {
                        match priority {
                            Some(p) => println!("Approved task #{id} at priority {p}"),
                            None => println!("Approved task #{id}"),
                        }
                    }
                }
                "split" => {
                    let id = task_id(&mut a);
                    let edit = a.flag("--edit");
                    let file = a.opt("--file");
                    finish(&a);
                    act_as_owner();
                    let r = or_die(d.call("GET", &format!("/tasks/{id}/split"), None));
                    let parts = r["parts"].clone();
                    let edited = if let Some(f) = file {
                        let text = std::fs::read_to_string(&f)
                            .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}")));
                        Some(text)
                    } else if edit {
                        let path = std::env::temp_dir().join(format!("mason-split-{id}.json"));
                        let shown = serde_json::to_string_pretty(&json!({"parts": parts}))
                            .unwrap_or_default();
                        std::fs::write(&path, shown).unwrap_or_else(|e| {
                            die(&format!("cannot write {}: {e}", path.display()))
                        });
                        let editor = std::env::var("VISUAL")
                            .or_else(|_| std::env::var("EDITOR"))
                            .unwrap_or_else(|_| "vi".into());
                        let ok = std::process::Command::new("sh")
                            .arg("-c")
                            .arg(format!("{editor} \"$0\""))
                            .arg(&path)
                            .status()
                            .map(|s| s.success())
                            .unwrap_or(false);
                        if !ok {
                            die("the editor did not finish; nothing was kept");
                        }
                        let text = std::fs::read_to_string(&path).unwrap_or_default();
                        let _ = std::fs::remove_file(&path);
                        Some(text)
                    } else {
                        None
                    };
                    match edited {
                        None => {
                            let v = if r["edited"].as_bool() == Some(true) {
                                " (edited)"
                            } else {
                                ""
                            };
                            println!(
                                "Task #{id}: split into {} parts{v}",
                                parts.as_array().map_or(0, Vec::len)
                            );
                            for (i, p) in parts.as_array().into_iter().flatten().enumerate() {
                                println!(
                                    "  {}. {}  after {}  priority {}",
                                    i + 1,
                                    p["title"].as_str().unwrap_or(""),
                                    p["after"],
                                    p["priority"].as_str().unwrap_or("(the task's)")
                                );
                            }
                        }
                        Some(text) => {
                            let v: serde_json::Value = serde_json::from_str(&text)
                                .unwrap_or_else(|e| die(&format!("the file is not JSON: {e}")));
                            let parts = if v.is_array() { v } else { v["parts"].clone() };
                            let r = or_die(d.call(
                                "POST",
                                &format!("/tasks/{id}/split"),
                                Some(&json!({"parts": parts})),
                            ));
                            println!(
                                "Task #{id}: {} parts kept; `mason task approve {id} --split` files them",
                                r["parts"].as_array().map_or(0, Vec::len)
                            );
                        }
                    }
                }
                "refine" => {
                    let id = task_id(&mut a);
                    let note = a.opt("--note");
                    finish(&a);
                    act_as_owner();
                    or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/refine"),
                        Some(&json!({"note": note})),
                    ));
                    println!("Task #{id}: refining; the brief arrives as a note (see `mason task notes {id}`)");
                }
                "submit" => {
                    let parsed =
                        submit::parse(&std::mem::take(&mut a.rest)).unwrap_or_else(|e| die(&e));
                    if !parsed.review {
                        act_as_owner();
                    }
                    let body = parsed.body_file.as_ref().map_or_else(String::new, |f| {
                        std::fs::read_to_string(f)
                            .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}")))
                    });
                    let project = parsed.project.clone().unwrap_or_else(|| {
                        let s = or_die(d.call("GET", "/status", None));
                        let ps: Vec<String> = s["projects"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect();
                        match ps.as_slice() {
                            [one] => one.clone(),
                            [] => die("no projects are configured (see `mason doctor`)"),
                            many => die(&format!(
                                "which project? use --project with one of: {}",
                                many.join(", ")
                            )),
                        }
                    });
                    let r = or_die(d.call(
                        "POST",
                        "/tasks/submit",
                        Some(&submit::request(&parsed, &project, &body)),
                    ));
                    if json_out {
                        return println!("{r:#}");
                    }
                    println!("{}", submit::done(&r, &project));
                }
                "approve-protected" => {
                    let id = task_id(&mut a);
                    let off = a.flag("--off");
                    finish(&a);
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/approve-protected"),
                        Some(&json!({"on": !off})),
                    ));
                    println!(
                        "Task #{id}: approve protected file changes {} ({})",
                        if off { "off" } else { "on" },
                        r["effect"].as_str().unwrap_or("")
                    );
                    let covered: Vec<&str> = r["workflows"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|w| w.as_str())
                        .collect();
                    if !covered.is_empty() {
                        println!(
                            "Workflow files approved as committed: {}",
                            covered.join(", ")
                        );
                    } else if !off {
                        println!(
                            "No committed workflow change on its branch, so no workflow edit is approved"
                        );
                    }
                }
                "waive-weakening" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    act_as_owner();
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/waive-weakening"), None));
                    println!(
                        "Waived the weakening findings of task #{id} for diff {}; any further commit needs a new waiver",
                        r["diff_hash"].as_str().unwrap_or("")
                    );
                }
                "unblock" | "block" | "revive" => {
                    let id = task_id(&mut a);
                    let list = |v: String, flag: &str| -> Vec<u64> {
                        v.split(',')
                            .map(|x| {
                                x.trim()
                                    .trim_start_matches('#')
                                    .parse::<u64>()
                                    .unwrap_or_else(|_| {
                                        die(&format!("{flag} takes task ids like 3,4, not {x:?}"))
                                    })
                            })
                            .collect()
                    };
                    let body = match sub.as_str() {
                        "unblock" => {
                            let from = a.opt("--from").map(|v| list(v, "--from"));
                            let all = a.flag("--all");
                            match (from, all) {
                                (Some(_), true) => die("use --from or --all, not both"),
                                (Some(f), false) => Some(json!({"from": f})),
                                (None, true) => Some(json!({"all": true})),
                                (None, false) => die("which blockers? --from ID[,ID...] or --all"),
                            }
                        }
                        "block" => {
                            let after = a
                                .opt("--after")
                                .map(|v| list(v, "--after"))
                                .unwrap_or_else(|| {
                                    die("block after which tasks? --after ID[,ID...]")
                                });
                            Some(json!({"after": after}))
                        }
                        _ => None,
                    };
                    finish(&a);
                    // The owner's identity, as `approve` takes it: this user's, unless MASON_AS says otherwise.
                    act_as_owner();
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/{sub}"), body.as_ref()));
                    println!("{}", r["message"].as_str().unwrap_or("done"));
                }
                "relink" => {
                    let id = task_id(&mut a);
                    let issue: u64 = a
                        .opt("--issue")
                        .and_then(|v| v.trim_start_matches('#').parse().ok())
                        .unwrap_or_else(|| die("which issue? --issue N"));
                    finish(&a);
                    act_as_owner();
                    or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/relink"),
                        Some(&json!({"issue": issue})),
                    ));
                    println!("Task #{id} is now linked to issue #{issue}");
                }
                "reject" => {
                    let id = task_id(&mut a);
                    let reason = Some(own_reason(&mut a))
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| "no reason given".into());
                    std::env::set_var("MASON_REASON", &reason);
                    finish(&a);
                    or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/reject"),
                        Some(&json!({"reason": reason})),
                    ));
                    println!("Rejected task #{id}");
                }
                "explore-anyway" => {
                    let id = task_id(&mut a);
                    finish(&a);
                    let r = or_die(d.call("POST", &format!("/tasks/{id}/explore-anyway"), None));
                    println!(
                        "Task #{id} will explore (step {})",
                        r["step"].as_str().unwrap_or("?")
                    );
                }
                "override" => {
                    let id = task_id(&mut a);
                    let key = a
                        .pos()
                        .unwrap_or_else(|| die("which setting? e.g. step.develop.model"));
                    let value = a.pos().unwrap_or_else(|| die("which value?"));
                    finish(&a);
                    or_die(d.call("POST", &format!("/tasks/{id}/overrides"), Some(&json!({"key": key, "value": value, "owner": std::env::var("USER").unwrap_or_else(|_| "owner".into())}))));
                    println!("Task #{id}: {key} = {value}");
                }
                "attach" => {
                    let id = task_id(&mut a);
                    let mut paths = vec![];
                    while let Some(p) = a.pos() {
                        paths.push(p);
                    }
                    finish(&a);
                    if paths.is_empty() {
                        die("which files? mason task attach <id> FILE...");
                    }
                    for (name, bytes) in read_attachments(&paths) {
                        let r = upload(&d, id, &name, &bytes, false)
                            .unwrap_or_else(|e| die(&format!("{name:?} was not stored: {e}")));
                        println!(
                            "Task #{id}: attached {}",
                            r["attachment"]["name"].as_str().unwrap_or(&name)
                        );
                    }
                }
                "detach" => {
                    let id = task_id(&mut a);
                    let name = a.pos().unwrap_or_else(|| die("which file? give its name"));
                    finish(&a);
                    act_as_owner();
                    let path = format!("/tasks/{id}/attachments/{}", client::percent_encode(&name));
                    or_die(d.call("DELETE", &path, None));
                    println!("Task #{id}: removed {name}");
                }
                "note" => {
                    let id = task_id(&mut a);
                    let post = a.flag("--post");
                    let text = if let Some(t) = a.opt("--text") {
                        t
                    } else if let Some(f) = a.opt("--file") {
                        std::fs::read_to_string(&f)
                            .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}")))
                    } else if a.flag("-") {
                        let mut s = String::new();
                        let _ = std::io::stdin().read_to_string(&mut s);
                        s
                    } else {
                        die("give --text T, --file F or - (stdin)")
                    };
                    finish(&a);
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/notes"),
                        Some(&json!({"text": text, "post": post})),
                    ));
                    println!("Task #{id}: note added");
                    if post {
                        if r["posted"].as_bool() == Some(true) {
                            println!("  posted to the issue");
                        } else {
                            println!("  not posted (no issue, or the tracker refused)");
                        }
                    }
                }
                "notes" => {
                    let id = task_id(&mut a);
                    let clear = a.flag("--clear");
                    finish(&a);
                    if clear {
                        // Owner only, as `priority` is.
                        act_as_owner();
                        let r = or_die(d.call(
                            "POST",
                            &format!("/tasks/{id}/owner-notes/clear"),
                            Some(&json!({})),
                        ));
                        println!("Task #{id}: cleared {} owner note(s)", r["cleared"]);
                    } else {
                        let r = or_die(d.call("GET", &format!("/tasks/{id}/owner-notes"), None));
                        let notes = r["notes"].as_array().cloned().unwrap_or_default();
                        if notes.is_empty() {
                            println!("Task #{id} has no owner notes.");
                        }
                        for n in notes {
                            println!(
                                "[{}] {}: {}",
                                n["at_ms"],
                                n["step"].as_str().unwrap_or("?"),
                                n["note"].as_str().unwrap_or("")
                            );
                        }
                    }
                }
                "edit" => {
                    let id = task_id(&mut a);
                    let title = a.opt("--title");
                    let body = if let Some(b) = a.opt("--body") {
                        Some(if b == "-" {
                            let mut s = String::new();
                            let _ = std::io::stdin().read_to_string(&mut s);
                            s
                        } else {
                            b
                        })
                    } else {
                        a.opt("--body-file").map(|f| {
                            std::fs::read_to_string(&f)
                                .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}")))
                        })
                    };
                    let reason = own_reason(&mut a);
                    if !reason.is_empty() {
                        std::env::set_var("MASON_REASON", &reason);
                    }
                    finish(&a);
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/edit"),
                        Some(&json!({"title": title, "body": body, "reason": reason})),
                    ));
                    println!(
                        "Task #{id} edited ({}). A step already running keeps the prompt it started with; the next step reads the new text.",
                        r["state"].as_str().unwrap_or("?")
                    );
                }
                "hold" => {
                    let id = task_id(&mut a);
                    let off = a.flag("--off");
                    let reason = own_reason(&mut a);
                    finish(&a);
                    // Owner only, as `priority` is.
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/hold"),
                        Some(&json!({"off": off, "reason": reason})),
                    ));
                    println!("{}", r["note"].as_str().unwrap_or(""));
                }
                "priority" => {
                    let id = task_id(&mut a);
                    let level = a
                        .pos()
                        .unwrap_or_else(|| die("which priority? urgent, high, normal or low"));
                    finish(&a);
                    // Owner only: this user's identity, as `unblock` takes it, unless MASON_AS says otherwise.
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/priority"),
                        Some(&json!({"priority": level})),
                    ));
                    let landing = if r["landing_queued"].as_bool() == Some(true) {
                        "; it waits to land, and the next batch is planned with this priority"
                    } else {
                        ""
                    };
                    println!(
                        "Task #{id}: priority {level} ({} waiting request(s) re-ranked{landing})",
                        r["reranked"]
                    );
                }
                "budget" => {
                    let id = task_id(&mut a);
                    let raise = a.flag("--raise");
                    finish(&a);
                    let r = if raise {
                        act_as_owner();
                        or_die(d.call("POST", &format!("/tasks/{id}/budget"), None))
                    } else {
                        or_die(d.call("GET", &format!("/tasks/{id}/budget"), None))
                    };
                    print_budget(id, &r);
                }
                "update-priority" => {
                    let id = task_id(&mut a);
                    let level = a
                        .pos()
                        .unwrap_or_else(|| die("which update priority? urgent or normal"));
                    finish(&a);
                    if !matches!(level.as_str(), "urgent" | "normal") {
                        die("which update priority? urgent or normal");
                    }
                    // Owner only, as `priority` is.
                    act_as_owner();
                    or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/update-priority"),
                        Some(&json!({"priority": level})),
                    ));
                    println!(
                        "Task #{id}: update priority {level} (the daemon's own update {} when it lands)",
                        if level == "urgent" { "goes at once" } else { "waits for a cheap moment" }
                    );
                }
                "run-on" => {
                    let id = task_id(&mut a);
                    let to = a.pos().unwrap_or_else(|| {
                        die("where? local, remote, favor-local, favor-remote or default")
                    });
                    finish(&a);
                    if !matches!(
                        to.as_str(),
                        "github" | "local" | "remote" | "favor-local" | "favor-remote" | "default"
                    ) {
                        die("where? local, remote, favor-local, favor-remote or default");
                    }
                    // Owner only, as `priority` is.
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/run_on"),
                        Some(&json!({"to": to})),
                    ));
                    println!(
                        "Task #{id}: {} (from the next suite or check; a run in progress is not moved)",
                        r["run_on"]["line"].as_str().unwrap_or("?")
                    );
                }
                "testing" => {
                    let id = task_id(&mut a);
                    let level = a
                        .pos()
                        .unwrap_or_else(|| die("which level? none, smoke, medium or full"));
                    let exact = a.flag("--override");
                    finish(&a);
                    if let Err(e) = mason_core::testing_level::TestingLevel::parse(&level) {
                        die(&e);
                    }
                    // Owner only, as `priority` is.
                    act_as_owner();
                    let r = or_die(d.call(
                        "POST",
                        &format!("/tasks/{id}/testing"),
                        Some(&json!({"level": level, "override": exact})),
                    ));
                    println!(
                        "Task #{id}: testing {}",
                        r["testing"]["line"].as_str().unwrap_or("?")
                    );
                }
                other => die(&format!("unknown task command {other:?}\n\n{HELP}")),
            }
        }
        other => die(&format!("unknown command {other:?}\n\n{HELP}")),
    }
}

fn every_text(ms: u64) -> String {
    match ms {
        m if m >= 86_400_000 && m % 86_400_000 == 0 => format!("{}d", m / 86_400_000),
        m if m >= 3_600_000 && m % 3_600_000 == 0 => format!("{}h", m / 3_600_000),
        m if m >= 60_000 && m % 60_000 == 0 => format!("{}m", m / 60_000),
        m if m % 1000 == 0 => format!("{}s", m / 1000),
        m => format!("{m}ms"),
    }
}

fn ms_text(ms: u64) -> String {
    match ms {
        m if m >= 3_600_000 => format!("{:.1}h", m as f64 / 3_600_000.0),
        m if m >= 60_000 => format!("{:.1}m", m as f64 / 60_000.0),
        m => format!("{:.1}s", m as f64 / 1000.0),
    }
}

fn print_health(r: &serde_json::Value) {
    println!("Findings and what came of their fixes");
    let list = r["findings"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("  none yet");
    }
    for f in list {
        println!(
            "  #{:<3} [{}] {} (proposal #{}, metric {})",
            f["id"],
            f["verdict"].as_str().unwrap_or("?"),
            f["title"].as_str().unwrap_or(""),
            f["task"],
            f["metric"].as_str().unwrap_or("?")
        );
        if let Some(t) = f["text"].as_str().filter(|t| !t.is_empty()) {
            println!("        {t}");
        }
    }
    println!("Flaky tests (last 7 days)");
    let flaky = r["flaky"].as_object().cloned().unwrap_or_default();
    if flaky.is_empty() {
        println!("  none");
    }
    for (name, n) in flaky {
        println!("  {name} ({n} time(s))");
    }
    if let Some(p) = r["pipeline"].as_object() {
        let n = p["findings"].as_array().map_or(0, Vec::len);
        println!(
            "Pipeline checks: {}",
            if n == 0 {
                "healthy".to_string()
            } else {
                format!("{n} finding(s); `mason health pipeline`")
            }
        );
    }
    println!("Recurring jobs");
    for s in r["schedules"].as_array().cloned().unwrap_or_default() {
        println!(
            "  {:<28} every {:<6} runs {:<4} {}",
            s["name"].as_str().unwrap_or("?"),
            every_text(s["every_ms"].as_u64().unwrap_or(0)),
            s["runs"],
            s["last_status"].as_str().unwrap_or("")
        );
        if let Some(l) = s["runs_here_line"].as_str() {
            println!("    {l}");
        }
        print_command_run(&s["command"]);
    }
    println!(
        "Stall watch: {} SIGCONT(s) sent to stopped processes, {} silent tree(s) killed",
        r["stall_watch"]["sigconts"], r["stall_watch"]["kills"]
    );
    println!(
        "Monitor sessions closed for not reading: {}",
        r["ws_sessions_closed_for_not_reading"]
            .as_u64()
            .unwrap_or(0)
    );
    let q = r["triage"]["queue"].as_array().map_or(0, Vec::len);
    println!(
        "Triage: {} ({} waiting for your review, {} reviewed)",
        if r["triage"]["enabled"].as_bool().unwrap_or(false) {
            "on"
        } else {
            "off"
        },
        q,
        r["triage"]["reviewed"]
    );
}

/// A `command` schedule's last run under its row: exit, duration, the end of the output, the log.
fn print_command_run(c: &serde_json::Value) {
    if !c.is_object() {
        return;
    }
    println!(
        "    last run: exit {}, {:.1}s{}; log {}",
        c["exit"],
        c["duration_ms"].as_u64().unwrap_or(0) as f64 / 1000.0,
        match c["failures"].as_u64().unwrap_or(0) {
            0 => String::new(),
            n => format!(", {n} failed in a row"),
        },
        c["log"].as_str().unwrap_or("?")
    );
    let tail = c["tail"].as_str().unwrap_or("");
    let lines: Vec<&str> = tail.lines().collect();
    for l in &lines[lines.len().saturating_sub(5)..] {
        println!("      {l}");
    }
}

/// `mason report context`: the daemon's `context` section, one line per step and bucket.
fn print_context_report(r: &serde_json::Value) {
    let rows = r.as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        println!("no agent run in the window reported its context");
        return;
    }
    println!("send-backs by peak context fill:");
    println!("  step         peak fill   runs  sent back   rate");
    for x in &rows {
        println!(
            "  {:<12} {:<9} {:>6} {:>10}  {:>4}%",
            x["step"].as_str().unwrap_or("?"),
            x["bucket"].as_str().unwrap_or("?"),
            x["runs"],
            x["sent_back"],
            x["rate_percent"]
        );
    }
}

/// The `landing` section of `mason report` (s3759): one block per project.
fn print_landing(landing: &serde_json::Value) {
    let min = |v: &serde_json::Value| {
        v.as_u64()
            .map_or("-".to_string(), |m| format!("{:.1}m", m as f64 / 60_000.0))
    };
    for (project, v) in landing.as_object().into_iter().flatten() {
        let l = &v["land_steps"];
        println!(
            "landing {project}: {} land step(s), mean {}, median {}",
            l["count"],
            min(&l["mean_ms"]),
            min(&l["median_ms"])
        );
        if l["count"].as_u64().is_some_and(|n| n > 0) {
            println!(
                "  {:<16} {:>10} {:>10} {:>10}  (mean per land step)",
                "batch step", "own batch", "behind", "total"
            );
            for row in l["rows"].as_array().into_iter().flatten() {
                println!(
                    "  {:<16} {:>10} {:>10} {:>10}",
                    row["step"].as_str().unwrap_or(""),
                    min(&row["mean_own_ms"]),
                    min(&row["mean_behind_ms"]),
                    min(&row["mean_total_ms"])
                );
            }
            println!(
                "  in batches that did not land: {}% of land time (in batches still open: {})",
                l["not_landed_percent"],
                min(&l["open_batch_ms"])
            );
        }
        let r = &v["post_land"];
        println!(
            "  post-land runs {}: green {}, red {}, unfinished {}, no result {} (still open: {})",
            r["runs"], r["green"], r["red"], r["unfinished"], r["no_result"], r["open"]
        );
        let b = &v["batches"];
        println!(
            "  batches {}  steps not recorded {}  suite segments not recorded {}",
            b["total"], b["steps_not_recorded"], b["segments_not_recorded"]
        );
        for s in v["suites"].as_array().into_iter().flatten() {
            println!(
                "  suite {} on {}: {} segment(s)",
                s["suite"].as_str().unwrap_or("?"),
                s["host"].as_str().unwrap_or("(no host recorded)"),
                s["segments"]
            );
            for (phase, p) in s["phases"].as_object().into_iter().flatten() {
                println!(
                    "    {phase:<10} {:>4}  total {:>9}  median {:>8}",
                    p["segments"],
                    min(&p["total_ms"]),
                    min(&p["median_ms"])
                );
            }
        }
        let reds = &v["red_tests"];
        println!("  red tests (in {} batch(es)):", reds["batches_with_reds"]);
        for (key, label) in [
            ("flaky", "flaky"),
            ("base_red", "red at the base"),
            ("parked", "parked on a task"),
            ("excused", "excused otherwise"),
            ("unresolved", "unresolved"),
        ] {
            println!(
                "    {label:<18} {} in {} batch(es)",
                reds[key]["tests"], reds[key]["batches"]
            );
        }
        println!(
            "    {:<18} {}",
            "passed on another system", reds["passed_on_another_system"]
        );
    }
}

/// `mason report` as text: one block per section, from the daemon's `/report`.
fn print_report(r: &serde_json::Value) {
    let ms = |v: &serde_json::Value| {
        v.as_u64()
            .map_or("-".to_string(), |m| format!("{}s", m / 1000))
    };
    println!(
        "landed {}  failed {}",
        r["landed"]["total"], r["failed"]["total"]
    );
    for (title, key) in [("landed", "landed"), ("failed", "failed")] {
        if let Some(days) = r[key]["per_day"].as_object() {
            for (day, ps) in days {
                println!("  {title} {day}: {ps}");
            }
        }
    }
    let l = &r["lead_time_ms"];
    println!(
        "lead time (admitted to landed): median {}  p90 {}  ({} tasks)",
        ms(&l["median"]),
        ms(&l["p90"]),
        l["samples"]
    );
    if !r["runner_hours"].is_null() {
        println!("runner hours: {}", r["runner_hours"]["hours"]);
        for c in r["runner_hours"]["by_class"]
            .as_array()
            .into_iter()
            .flatten()
        {
            println!(
                "  {:<16} {:>8} h  {} run(s)",
                c["class"].as_str().unwrap_or(""),
                c["hours"],
                c["runs"]
            );
        }
        for st in r["stage_times"].as_array().into_iter().flatten().take(12) {
            println!(
                "  stage {}/{}: {} run(s)  median {}  p90 {}",
                st["class"].as_str().unwrap_or(""),
                st["stage"].as_str().unwrap_or(""),
                st["runs"],
                ms(&st["median_ms"]),
                ms(&st["p90_ms"])
            );
        }
        println!(
            "batch size: median {}  max {}  ({} batches)   debts made {}  paid {}  open {} (repay tasks open {})",
            r["batch_size"]["median"],
            r["batch_size"]["max"],
            r["batch_size"]["batches"],
            r["debts"]["made"],
            r["debts"]["paid"],
            r["debts"]["open"],
            r["debts"]["repay_tasks_open"]
        );
    }
    println!("send-backs: {}", r["send_backs"]["total"]);
    for (k, v) in r["send_backs"]["by_reason"]
        .as_object()
        .into_iter()
        .flatten()
    {
        println!("  {v:>4}  {k}");
    }
    for (k, v) in r["send_backs"]["by_suite"]
        .as_object()
        .into_iter()
        .flatten()
    {
        println!("  suite {k}: {v}");
    }
    println!("task failures:");
    for f in r["failures"].as_array().into_iter().flatten() {
        println!(
            "  {:>4}  [{}] {}",
            f["count"],
            f["class"].as_str().unwrap_or(""),
            f["reason"].as_str().unwrap_or("")
        );
    }
    println!("waits:");
    for w in r["waits"].as_array().into_iter().flatten() {
        println!(
            "  {:<16} count {:>4}  total {:>8}  median {}",
            w["class"].as_str().unwrap_or(""),
            w["count"],
            ms(&w["total_ms"]),
            ms(&w["median_ms"])
        );
    }
    if let Some(n) = r["host_switches"]["switches"].as_u64() {
        println!("home host switches: {n}");
        for t in r["host_switches"]["tasks"].as_array().into_iter().flatten() {
            println!(
                "  #{} ({}): {} switch(es)",
                t["task"],
                t["project"].as_str().unwrap_or(""),
                t["count"]
            );
            for why in t["reasons"].as_array().into_iter().flatten() {
                println!("      {}", why.as_str().unwrap_or(""));
            }
        }
    }
    println!("owner interventions: {}", r["interventions"]["total"]);
    for (k, v) in r["interventions"]["by_kind"]
        .as_object()
        .into_iter()
        .flatten()
    {
        println!("  {v:>4}  {k}");
    }
    let diagnoses = &r["diagnoses"];
    println!("diagnoses by cause: {}", diagnoses["total"]);
    let causes = mason_adapter_api::contract::DIAGNOSIS_CAUSES
        .iter()
        .map(|c| (*c, &diagnoses["by_cause"][*c]))
        .chain([("unlabelled", &diagnoses["unlabelled"])]);
    for (cause, c) in causes {
        let example = c["example_task"]
            .as_u64()
            .map_or(String::new(), |t| format!("  e.g. #{t}"));
        println!(
            "  {:>4}  {cause}{example}",
            c["count"].as_u64().unwrap_or(0)
        );
    }
    print_landing(&r["landing"]);
    let b = &r["batches"];
    if b["total"].as_u64().is_some_and(|n| n > 0) {
        println!(
            "landing batches: {}  landed {}  red {}  timed out {} (twice {})",
            b["total"], b["landed"], b["red"], b["timed_out"], b["timed_out_twice"]
        );
        let fix = &b["fix_forward"];
        if !fix.is_null() {
            println!(
                "  split {} ({} probes)  fix-forward {} (fixed {}, refused {}, still red {}, timed out {})",
                b["split"], b["split_runs"], fix["attempts"], fix["fixed"],
                fix["refused"], fix["still_red"], fix["timed_out"],
            );
        }
        let m = &b["landed_by_mode"];
        if m["alone"].as_u64().is_some_and(|n| n > 0)
            || b["post_land_reds"].as_u64().is_some_and(|n| n > 0)
        {
            println!(
                "  landed alone (verify after) {}  in a batch {}  post-land reds {}",
                m["alone"], m["batched"], b["post_land_reds"]
            );
        }
    }
    println!(
        "host losses {}  flaky sightings {}  open debts {}",
        r["host_losses"],
        r["flaky"]["sightings"],
        r["open_debts"].as_array().map_or(0, Vec::len)
    );
    let phases = r["fail_first"].as_array().cloned().unwrap_or_default();
    if !phases.is_empty() {
        println!("fail-first (test step rounds that ran a first phase or ended red):");
        for p in &phases {
            println!(
                "  {}: {} round(s), {} red, {} red in the first phase; mean time to first red {}; slot time saved {} ({} round(s) with no estimate)",
                p["suite"].as_str().unwrap_or("?"),
                p["rounds"],
                p["red_rounds"],
                p["red_in_first_phase"],
                ms(&p["mean_first_red_ms"]),
                ms(&p["saved_ms"]),
                p["saved_unknown"]
            );
        }
    }
    print_prompt_cache(&r["prompt_cache"]);
    let ledger = r["ledger_runs"].as_array().cloned().unwrap_or_default();
    if !ledger.is_empty() {
        println!("known-red re-runs after landings (wall time; floor is the test-wait floor they ran under):");
        let secs = |v: &serde_json::Value| format!("{:.0}s", v.as_f64().unwrap_or(0.0) / 1000.0);
        for l in &ledger {
            println!(
                "  {} {}: {} run(s), median {}, longest {}, total {}, floor {}s",
                l["project"].as_str().unwrap_or(""),
                l["suite"].as_str().unwrap_or(""),
                l["runs"],
                secs(&l["median_ms"]),
                secs(&l["max_ms"]),
                secs(&l["total_ms"]),
                l["floor_s"]
            );
        }
    }
    let slow = r["slowest_tests"].as_array().cloned().unwrap_or_default();
    if !slow.is_empty() {
        println!("slowest tests (median run time of the last runs, without the wait for a test world; share of the suite's tests):");
        for t in &slow {
            println!(
                "  {:>8}  {:>5}%  {}::{}{}",
                format!("{:.2}s", t["median_ms"].as_f64().unwrap_or(0.0) / 1000.0),
                t["share_percent"],
                t["suite"].as_str().unwrap_or(""),
                t["test"].as_str().unwrap_or(""),
                match t["host"].as_str().unwrap_or("") {
                    "" => String::new(),
                    h => format!("  [{h}]"),
                }
            );
        }
    }
}

/// How well each provider's prompt cache did, by project (#4588). A figure a provider does
/// not report says so.
fn print_prompt_cache(v: &serde_json::Value) {
    let Some(rows) = v.as_array().filter(|r| !r.is_empty()) else {
        return;
    };
    println!("Prompt cache:");
    for r in rows {
        let or_not = |v: &serde_json::Value, unit: &str| {
            if v.is_null() {
                "not reported".to_string()
            } else {
                format!("{v}{unit}")
            }
        };
        let resumes = &r["resumes"];
        let resumes = if resumes.is_null() {
            "not reported".to_string()
        } else {
            format!(
                "{} warm, {} cold ({} tokens rewritten), {} continued fresh",
                resumes["warm"], resumes["cold"], resumes["cold_rewritten"], resumes["fresh"]
            )
        };
        let first = &r["first_turn"];
        let first = if first.is_null() {
            "not reported".to_string()
        } else {
            format!(
                "{} tokens on average ({} sessions)",
                first["avg_written"], first["sessions"]
            )
        };
        println!(
            "  {} {}: read from cache {}; written {}; resumes {resumes}; first turn wrote {first}",
            r["provider"].as_str().unwrap_or("?"),
            r["project"].as_str().unwrap_or("?"),
            or_not(&r["read_share_percent"], "% of input"),
            or_not(&r["tokens_written"], " tokens"),
        );
    }
}

/// `task show`'s "caused by" and "later fixed by" lines (#5055).
fn fix_cause_lines(t: &serde_json::Value) -> Vec<String> {
    let mut out = vec![];
    let causes: Vec<String> = t["caused_by"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let (kind, id) = (c["kind"].as_str().unwrap_or("?"), &c["id"]);
            let id = id.as_str().unwrap_or("?");
            let how = c["how"].as_str().unwrap_or("?");
            match kind {
                "commit" => format!("commit {id} ({how})"),
                _ => format!("{kind} #{id} ({how})"),
            }
        })
        .collect();
    if !causes.is_empty() {
        out.push(format!("caused by {}", causes.join(", ")));
    }
    let fixes: Vec<String> = t["later_fixed_by"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| format!("#{} ({})", f["task"], f["how"].as_str().unwrap_or("?")))
        .collect();
    if !fixes.is_empty() {
        out.push(format!("later fixed by {}", fixes.join(", ")));
    }
    out
}

/// "later fixed: 2 of 10 landed (20%); by testing level: medium 2/9, full 0/1" (#5055).
fn escaped_line(e: &serde_json::Value) -> String {
    let landed = e["landed"].as_u64().unwrap_or(0);
    if landed == 0 {
        return "later fixed: no landed task in the window".into();
    }
    let share = e["share"].as_f64().unwrap_or(0.0) * 100.0;
    let levels: Vec<String> = ["none", "smoke", "medium", "full"]
        .iter()
        .filter_map(|l| {
            let r = &e["by_testing_level"][l];
            let n = r["landed"].as_u64().filter(|n| *n > 0)?;
            Some(format!("{l} {}/{n}", r["later_fixed"]))
        })
        .collect();
    format!(
        "later fixed: {} of {landed} landed ({share:.0}%); by testing level: {}",
        e["later_fixed"],
        levels.join(", ")
    )
}

/// The per-project numbers of the digest (s255): p90 beside the median, send-backs per landed
/// task by class, retries by failure class, test-step run times, and what is not recorded.
fn print_digest_projects(r: &serde_json::Value) {
    let Some(m) = r["per_project"].as_object().filter(|m| !m.is_empty()) else {
        return;
    };
    println!("By project:");
    for (name, p) in m {
        println!("  {name}: {} landed", p["landed"]);
        let c = &p["claim_to_land"];
        match (c["median_ms"].as_u64(), c["p90_ms"].as_u64()) {
            (Some(med), Some(p90)) => println!(
                "    claim to land: median {}, p90 {} ({} task(s))",
                ms_text(med),
                ms_text(p90),
                c["samples"]
            ),
            _ => println!("    claim to land: no landed task in the window"),
        }
        let by = p["send_backs"]["by_class"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let per = p["send_backs"]["per_landed"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let parts: Vec<String> = by
            .iter()
            .map(|(k, n)| {
                let rate = per[k]
                    .as_f64()
                    .map_or("n/a".to_string(), |v| format!("{v:.2}"));
                format!("{k} {n} ({rate} per landed)")
            })
            .collect();
        println!("    send-backs: {}", parts.join(", "));
        println!("    {}", escaped_line(&p["escaped_bugs"]));
        let retries = p["retries_by_failure_class"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if retries.is_empty() {
            println!("    retries: none");
        } else {
            let parts: Vec<String> = retries
                .iter()
                .map(|(k, v)| format!("{k}: {} by hand, {} automatic", v["manual"], v["auto"]))
                .collect();
            println!("    retries: {}", parts.join("; "));
        }
        let t = &p["test_step_run_ms"];
        match (t["median"].as_u64(), t["p90"].as_u64()) {
            (Some(med), Some(p90)) => println!(
                "    test step run: median {}, p90 {} ({} run(s))",
                ms_text(med),
                ms_text(p90),
                t["runs"]
            ),
            _ => println!("    test step run: none in the window"),
        }
        println!("    run time per suite: not recorded");
        println!("    run_check calls per task: not recorded");
    }
}

/// What `task show` prints after an option's number when someone besides MASON acts (task 2511).
fn who_marker(who: &str) -> &'static str {
    match who {
        "owner" => " [you]",
        "both" => " [you + MASON]",
        _ => "",
    }
}

/// An option's owner steps as the lines `task show` prints under it: each step's machine,
/// directory, command, why and what to expect. Empty for an option with none.
fn owner_steps_lines(option: &Value) -> Vec<String> {
    let steps = option["owner_steps"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if steps.is_empty() {
        return vec![];
    }
    let version = option["steps_version"].as_u64().unwrap_or(0);
    let mut out = vec![format!(
        "     steps (version {version}), run by you, never by MASON:"
    )];
    for (i, s) in steps.iter().enumerate() {
        let get = |k: &str| s[k].as_str().unwrap_or("");
        let dir = if get("dir").is_empty() {
            String::new()
        } else {
            format!(" in {}", get("dir"))
        };
        out.push(format!(
            "     {}) on {}{dir}: {}",
            i + 1,
            get("host"),
            get("run")
        ));
        out.push(format!("        why: {}", get("why")));
        if !get("expect").is_empty() {
            out.push(format!("        expect: {}", get("expect")));
        }
    }
    out
}

/// What `mason task show` says of the trust reviewer's verdict on a protected change (#2941).
fn review_lines(t: &serde_json::Value) -> Vec<String> {
    let r = &t["review"];
    if !r.is_object() {
        return vec![];
    }
    let plain = |v: &serde_json::Value| {
        v.as_str()
            .unwrap_or("")
            .replace(|c: char| c.is_control(), " ")
    };
    let mut out = vec![format!(
        "  reviewer  {} ({}), {}: {}",
        plain(&r["verdict"]),
        plain(&r["model"]),
        plain(&r["status"]),
        plain(&r["summary"])
    )];
    for c in r["concerns"].as_array().into_iter().flatten() {
        out.push(format!("            concern: {}", plain(c)));
    }
    let rec = plain(&r["recommendation"]);
    if !rec.is_empty() {
        out.push(format!("            recommends: {rec}"));
    }
    out
}

/// The feedback a send-back carries: what the reviewer objects to and what it recommends.
fn send_back_message(r: &serde_json::Value) -> String {
    let mut lines = vec![format!(
        "The trust reviewer did not approve this change: {}",
        r["summary"].as_str().unwrap_or("(no summary)")
    )];
    for c in r["concerns"].as_array().into_iter().flatten() {
        lines.push(format!("- {}", c.as_str().unwrap_or("")));
    }
    if let Some(rec) = r["recommendation"].as_str().filter(|x| !x.is_empty()) {
        lines.push(format!("It recommends: {rec}"));
    }
    lines.join("\n")
}

/// What `mason self` says of the reviewer's work: its approvals of the last 7 days and the
/// objections that still wait for the owner.
fn review_summary_lines(r: &serde_json::Value) -> Vec<String> {
    let plain = |v: &serde_json::Value| {
        v.as_str()
            .unwrap_or("")
            .replace(|c: char| c.is_control(), " ")
    };
    let mut out = vec![];
    for o in r["open"].as_array().into_iter().flatten() {
        out.push(format!(
            "task #{:<4} REVIEWER {} ({}): {}",
            o["task"].to_string(),
            plain(&o["verdict"]).to_uppercase(),
            plain(&o["model"]),
            plain(&o["summary"])
        ));
        for c in o["concerns"].as_array().into_iter().flatten() {
            out.push(format!("            concern: {}", plain(c)));
        }
    }
    let approved = r["approved"].as_array().cloned().unwrap_or_default();
    out.push(format!(
        "{} protected change(s) approved by the reviewer in the last 7 days",
        approved.len()
    ));
    for a in approved {
        out.push(format!(
            "task #{:<4} approved by reviewer ({}): {}",
            a["task"].to_string(),
            plain(&a["model"]),
            plain(&a["summary"])
        ));
    }
    out
}

/// The step runs `task show` lists: each launch, and under its run what the agent said it
/// tried and gave up. The agent's words are printed on one line, without control characters.
fn run_lines(t: &serde_json::Value) -> Vec<String> {
    let plain = |v: &serde_json::Value| {
        v.as_str()
            .unwrap_or("")
            .replace(|c: char| c.is_control(), " ")
    };
    let mut out = vec![];
    for r in t["steps"].as_array().into_iter().flatten() {
        let launches = r["launches"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        for l in launches {
            out.push(format!(
                "  run {:<4} {:<9} {}",
                r["run"],
                l["kind"].as_str().unwrap_or(""),
                l["display"].as_str().unwrap_or("")
            ));
        }
        let skills: Vec<&str> = r["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str())
            .collect();
        if !skills.is_empty() {
            out.push(format!(
                "  run {:<4} skills    {}",
                r["run"],
                skills.join(", ")
            ));
        }
        let tried: Vec<&serde_json::Value> = t["tried"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|x| x["run"] == r["run"])
            .flat_map(|x| x["tried"].as_array().into_iter().flatten())
            .collect();
        if launches.is_empty() && !tried.is_empty() {
            out.push(format!("  run {:<4} {}", r["run"], plain(&r["name"])));
        }
        for e in tried {
            out.push(format!(
                "    tried   {} (dropped: {})",
                plain(&e["approach"]),
                plain(&e["why_dropped"])
            ));
        }
    }
    out
}

fn print_digest(r: &serde_json::Value) {
    let n = |k: &str| r[k].to_string();
    println!("Landed: {}", n("landed"));
    match r["median_claim_to_land_ms"].as_u64() {
        Some(m) => println!(
            "Median time from claim to land: {} ({} task(s))",
            ms_text(m),
            n("claim_to_land_samples")
        ),
        None => println!("Median time from claim to land: no landed task in the window"),
    }
    match r["interventions_per_landed"].as_f64() {
        Some(v) => println!(
            "Interventions per landed task: {v:.2} ({} interventions)",
            n("interventions")
        ),
        None => println!(
            "Interventions per landed task: n/a ({} interventions, none landed)",
            n("interventions")
        ),
    }
    match r["tokens_per_landed"].as_u64() {
        Some(v) => println!(
            "Tokens per landed task: {v} (input + output; recorded for {} of {} landed)",
            n("tokens_tasks"),
            n("landed")
        ),
        None => println!("Tokens per landed task: not recorded"),
    }
    print_digest_projects(r);
    println!("Time by state:");
    if let Some(m) = r["time_by_state_ms"].as_object() {
        for (k, v) in m {
            println!("  {k:<20} {}", ms_text(v.as_u64().unwrap_or(0)));
        }
    }
    println!("Waiting, by what was waited for:");
    for row in r["wait_by_class"].as_array().cloned().unwrap_or_default() {
        let count = row["count"]
            .as_u64()
            .map_or("-".to_string(), |c| c.to_string());
        let longest = match (row["longest_ms"].as_u64(), row["longest_task"].as_u64()) {
            (Some(ms), Some(t)) => format!("longest {} (#{t})", ms_text(ms)),
            _ => String::new(),
        };
        let share = row["share"]
            .as_f64()
            .map_or(String::new(), |s| format!("{:.0}% of task time", s * 100.0));
        println!(
            "  {:<12} {:<22} {:>4} wait(s)  total {:<7} {longest}  {share}",
            row["project"].as_str().unwrap_or("?"),
            row["class"].as_str().unwrap_or("?"),
            count,
            ms_text(row["total_ms"].as_u64().unwrap_or(0)),
        );
    }
    let ex = &r["exploring"];
    println!(
        "Exploring skipped for {} task(s); {} came back to exploring",
        ex["skipped"], ex["came_back"]
    );
    if let Some(m) = ex["by_route"].as_object() {
        for (route, v) in m {
            println!(
                "  {route:<16} {} task(s), {} came back",
                v["tasks"], v["came_back"]
            );
        }
    }
    println!("Forced landings:");
    let forced = r["forced_landings"].as_array().cloned().unwrap_or_default();
    if forced.is_empty() {
        println!("  none");
    }
    for f in forced {
        println!(
            "  task #{} ({}, {}): {}",
            f["task"],
            f["project"].as_str().unwrap_or("?"),
            f["kind"].as_str().unwrap_or("?"),
            f["reason"].as_str().unwrap_or("")
        );
    }
    let tri = &r["triage"];
    if tri["answered_by_triage"].as_u64().unwrap_or(0)
        + tri["escalated_by_triage"].as_u64().unwrap_or(0)
        > 0
    {
        println!(
            "Triage: {} answered, {} escalated, {} audited (owner agreed {}, disagreed {})",
            tri["answered_by_triage"],
            tri["escalated_by_triage"],
            tri["audited"],
            tri["audited_agreed"],
            tri["audited_disagreed"]
        );
    }
    println!("Flaky: {}", r["flaky"].as_object().map_or(0, |m| m.len()));
    println!(
        "Debts outstanding: {}",
        r["debts_outstanding"].as_array().map_or(0, Vec::len)
    );
    println!("Fixes:");
    let fs = r["findings"].as_array().cloned().unwrap_or_default();
    if fs.is_empty() {
        println!("  none");
    }
    for f in fs {
        println!(
            "  #{} {} [{}] {}",
            f["id"],
            f["title"].as_str().unwrap_or(""),
            f["verdict"].as_str().unwrap_or("?"),
            f["text"].as_str().unwrap_or("")
        );
    }
}

fn tokens_text(t: &Value, out: &mut String) {
    for (title, key) in [
        ("by project", "byProject"),
        ("by model", "byModel"),
        ("top tasks", "topTasks"),
    ] {
        let lines = t[key].as_array().cloned().unwrap_or_default();
        if lines.is_empty() {
            continue;
        }
        out.push_str(&format!("    {title}:\n"));
        for l in lines {
            let n = |k: &str| mason_pipeline::uint(&l[k]);
            let mut parts = vec![];
            for (label, k) in [
                ("in", "input"),
                ("out", "output"),
                ("cache read", "cacheRead"),
                ("cache write", "cacheWrite"),
            ] {
                if let Some(v) =
                    n(k).filter(|_| l[format!("has{}", pascal(k))].as_bool() == Some(true))
                {
                    parts.push(format!("{label} {}", mason_core::usage_text::count(v)));
                }
            }
            if l["hasCost"].as_bool() == Some(true) {
                parts.push(format!("${:.2}", l["costUsd"].as_f64().unwrap_or(0.0)));
            }
            out.push_str(&format!(
                "      {}: {} ({})\n",
                l["name"].as_str().unwrap_or("?"),
                if parts.is_empty() {
                    "nothing reported".to_string()
                } else {
                    parts.join(", ")
                },
                l["age"].as_str().unwrap_or("")
            ));
        }
    }
}

fn pascal(k: &str) -> String {
    k.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| {
                f.to_uppercase().collect::<String>() + c.as_str()
            })
        })
        .collect()
}

/// The usage view as text, from its JSON.
/// `mason provider stats`: what was measured on MASON's own steps, beside the owner's figures.
fn provider_stats_text(r: &Value) -> String {
    let days = r["days"].as_u64().unwrap_or(0);
    let mut out = format!("Measured on MASON's own steps over the last {days} days:\n");
    for p in r["providers"].as_array().into_iter().flatten() {
        let n = |k: &str| mason_pipeline::uint(&p[k]).unwrap_or(0);
        let on = |k: &str| p[k].as_bool() == Some(true);
        let speed = p["speedTps"].as_f64().unwrap_or(0.0);
        out.push_str(&format!(
            "{} ({}) owner-given: tier {}, {}\n",
            p["account"].as_str().unwrap_or("?"),
            p["adapter"].as_str().unwrap_or("?"),
            p["tier"].as_str().unwrap_or("?"),
            if speed > 0.0 {
                format!("{speed:.0} tokens/s")
            } else {
                "speed not given".into()
            }
        ));
        let mean = if on("hasMeanDuration") {
            format!("{:.1} min", n("meanDurationMs") as f64 / 60_000.0)
        } else {
            "n/a".into()
        };
        let tokens = if on("hasTokensPerStep") {
            n("tokensPerStep").to_string()
        } else {
            "n/a".into()
        };
        let cost = if on("hasCostPerLanded") {
            format!("${:.2}", p["costPerLandedUsd"].as_f64().unwrap_or(0.0))
        } else {
            "n/a".into()
        };
        out.push_str(&format!(
            "  measured: {} steps; {} tasks developed, {} landed, {} on the first try; {} review rejections, {} red checks; mean {mean} per step, {tokens} tokens per step, {cost} reported cost per landed task\n",
            n("steps"),
            n("tasks"),
            n("landed"),
            n("firstTry"),
            n("reviewRejections"),
            n("redChecks"),
        ));
        let models: Vec<&str> = p["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !models.is_empty() {
            out.push_str(&format!("  models as reported: {}\n", models.join(", ")));
        }
    }
    let sh = &r["shadowRouting"];
    if let Some(total) = sh["comparisons"].as_u64() {
        out.push_str(&match sh["agreement_rate"].as_f64() {
            Some(rate) => format!(
                "Shadow routing: the measured preference agreed with the proxy's choice {} of {total} times ({:.0}%); it routes nothing.\n",
                sh["agreed"].as_u64().unwrap_or(0),
                rate * 100.0
            ),
            None => "Shadow routing: no comparison yet (needs two accounts of the same priority with landed tasks); it routes nothing.\n".to_string(),
        });
    }
    out.push_str(&challenge_line(&r["challenges"]));
    out
}

/// `mason provider stats --by model`: one line per (project, account, model, effort), most tasks
/// first as the daemon sends them.
fn provider_groups_text(r: &Value, project: Option<&str>) -> String {
    let mut out = String::new();
    for g in r["groups"].as_array().into_iter().flatten() {
        let s = |k: &str| g[k].as_str().unwrap_or("?");
        if project.is_some_and(|p| p != s("project")) {
            continue;
        }
        let n = |k: &str| mason_pipeline::uint(&g[k]).unwrap_or(0);
        let on = |k: &str| g[k].as_bool() == Some(true);
        let mean = if on("hasMeanDevelop") {
            format!("{:.1}", n("meanDevelopMs") as f64 / 60_000.0)
        } else {
            "n/a".into()
        };
        let tokens = if on("hasTokensPerLanded") {
            n("tokensPerLanded").to_string()
        } else {
            "n/a".into()
        };
        let cost = if on("hasCostPerLanded") {
            format!("${:.2}", g["costPerLandedUsd"].as_f64().unwrap_or(0.0))
        } else {
            "n/a".into()
        };
        let few = if n("tasks") < 20 { " (few tasks)" } else { "" };
        out.push_str(&format!(
            "{} {} {} effort {}: {} tasks, {} landed, {} first test green, {} first try, {} red checks, {} review rejections, {mean} develop min per task, {tokens} tokens and {cost} per landed task{few}\n",
            s("project"),
            s("account"),
            s("model"),
            s("effort"),
            n("tasks"),
            n("landed"),
            n("firstTestGreen"),
            n("firstTry"),
            n("redChecks"),
            n("reviewRejections"),
        ));
    }
    if out.is_empty() {
        out.push_str("No developed task in the window.\n");
    }
    out
}

/// The challenger's line of the report (task 2272): how often it agreed with a cause card or a
/// health verdict, and how often the owner chose otherwise when it refuted one.
fn challenge_line(c: &Value) -> String {
    let Some(n) = c["challenged"].as_u64() else {
        return String::new();
    };
    let g = |k: &str| c[k].as_u64().unwrap_or(0);
    match c["agreement_rate"].as_f64() {
        Some(rate) => format!(
            "Challenger: {n} cards challenged; it could not disprove {} and refuted {} ({:.0}% agreement), {} gave no answer; the owner answered {} refuted cards and chose otherwise than the recommendation {} times.\n",
            g("holds"),
            g("refuted"),
            rate * 100.0,
            g("failed"),
            g("refuted_answered"),
            g("refuted_owner_differed"),
        ),
        None => format!("Challenger: {n} cards challenged, none answered yet.\n"),
    }
}

/// `step 6 of 9: suites (round 1), 14 min` for a batch in a step, `ended: landed` for one that
/// has ended; nothing for a batch recorded before steps (#2657).
fn landing_step_line(b: &Value) -> Option<String> {
    if let Some(line) = b["step_line"].as_str() {
        let since = b["step"]["entered_ms"].as_u64().filter(|m| *m > 0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_millis() as u64);
        // How long in the step, against its usual time (#2659).
        let usual = b["step"]["typical_ms"]
            .as_u64()
            .filter(|t| *t > 0)
            .map_or(String::new(), |t| format!(" (usually {} min)", t / 60_000));
        return Some(match since {
            Some(at) => format!("{line}, {} min{usual}", now.saturating_sub(at) / 60_000),
            None => line.to_string(),
        });
    }
    b["ended"].as_str().map(|e| format!("ended: {e}"))
}

/// `lands ~07:25 if green, +~40 min per red round` for a live batch with an estimate (#3010).
fn landing_eta_line(b: &Value) -> Option<String> {
    b["eta_text"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// A project's queue estimates: per planned group `lands ~HH:MM` with its tasks, and how far
/// off the recent first estimates were (#3010).
/// The whole conflict graph of one project for `mason landing --conflicts` (#2826): one line
/// per pair or base conflict with its kind and files, then each waiting task's own line.
fn conflict_graph_lines(p: &Value) -> Vec<String> {
    let name = p["project"].as_str().unwrap_or("?");
    let edges = p["conflicts"].as_array().cloned().unwrap_or_default();
    if edges.is_empty() {
        return vec![format!("{name}: no conflicts among the waiting tasks")];
    }
    let mut out = vec![format!("{name}: {} conflict(s)", edges.len())];
    for e in &edges {
        let other = match &e["other"] {
            Value::String(s) => s.clone(),
            v => format!("#{v}"),
        };
        let files: Vec<&str> = e["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        out.push(format!(
            "  #{} -- {other}  {}  {}  {}",
            e["task"],
            e["kind"].as_str().unwrap_or("?"),
            if files.is_empty() {
                "-".to_string()
            } else {
                files.join(", ")
            },
            e["evidence"].as_str().unwrap_or("")
        ));
    }
    out
}

/// The project's known set on its base (#3572): a line for the red tests, and with `--verbose`
/// each with the base it was first seen red at and its fix. Under it, likewise, the flaky tests
/// (decision 4575) and the fixed tests being confirmed with their pass counts (#4728).
fn develop_red_lines(p: &Value, verbose: bool) -> Vec<String> {
    let red = &p["develop_red"];
    let mut out: Vec<String> = red["line"].as_str().map(String::from).into_iter().collect();
    for t in red["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|_| verbose)
    {
        let first = t["first_base"].as_str().unwrap_or("");
        let first = match first.get(..10).unwrap_or(first) {
            "" => "not recorded",
            f => f,
        };
        out.push(format!(
            "  {} [{}]: first base {first}, fix: {}",
            t["test"].as_str().unwrap_or("?"),
            t["suite"].as_str().unwrap_or("?"),
            t["fix"].as_str().unwrap_or("not tracked")
        ));
    }
    let flaky = &p["develop_flaky"];
    out.extend(flaky["line"].as_str().map(String::from));
    for t in flaky["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|_| verbose)
    {
        let last = match t["last_seen_ms"].as_u64() {
            Some(ms) if ms > 0 => ago(ms),
            _ => "not recorded".into(),
        };
        let fix = match t["fix_task"].as_u64() {
            Some(n) if n > 0 => format!("#{n} ({})", t["fix_state"].as_str().unwrap_or("?")),
            _ => "none".into(),
        };
        out.push(format!(
            "  {} [{}]: flaked {} times in 7 days, last seen {last}, fix: {fix}, cause: {}{}",
            t["test"].as_str().unwrap_or("?"),
            t["suite"].as_str().unwrap_or("?"),
            t["flakes"],
            t["cause"].as_str().unwrap_or("unknown"),
            if t["by_person"] == true {
                ", quarantined by a person"
            } else {
                ""
            }
        ));
    }
    let confirming = &p["develop_confirming"];
    out.extend(confirming["line"].as_str().map(String::from));
    for t in confirming["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|_| verbose)
    {
        out.push(format!(
            "  {} [{}]: {}/{} passes, fix: {}",
            t["test"].as_str().unwrap_or("?"),
            t["suite"].as_str().unwrap_or("?"),
            t["passes"],
            t["needed"],
            t["fix"].as_str().unwrap_or("not tracked")
        ));
    }
    out
}

fn landing_queue_eta_lines(p: &Value) -> Vec<String> {
    let mut out = vec![];
    for g in p["queue_eta"].as_array().into_iter().flatten() {
        let Some(t) = g["lands_text"].as_str().filter(|t| !t.is_empty()) else {
            continue;
        };
        let tasks: Vec<String> = g["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_u64().map(|t| format!("#{t}")))
            .collect();
        out.push(format!("queued {}: {t}", tasks.join(", ")));
    }
    if let Some(a) = p["eta_accuracy"].as_str().filter(|a| !a.is_empty()) {
        out.push(a.to_string());
    }
    out
}

/// What the current step says about how far along it is (#2658): the figure ("2 of 5 suites"),
/// its detail line, what it waits for, and the verification round.
fn landing_step_progress(b: &Value) -> Vec<String> {
    let step = &b["step"];
    let mut out = vec![];
    if let Some(p) = step["progress"].as_object() {
        let n = |k: &str| p.get(k).and_then(Value::as_u64).unwrap_or(0);
        let about = if p.get("approximate").and_then(Value::as_bool) == Some(true) {
            "~"
        } else {
            ""
        };
        out.push(format!(
            "{} of {about}{} {}",
            n("done"),
            n("total"),
            p.get("unit").and_then(Value::as_str).unwrap_or("")
        ));
    }
    if let Some(d) = step["detail"].as_str().filter(|d| !d.is_empty()) {
        out.push(d.to_string());
    }
    if let Some(w) = step["waiting"].as_str().filter(|w| !w.is_empty()) {
        out.push(format!("waiting: {w}"));
    }
    if let Some(r) = b["verify_round"].as_u64().filter(|r| *r > 0) {
        let limit = b["round_limit"].as_u64().unwrap_or(0);
        out.push(if limit > 0 {
            format!("verification round {r} of at most {limit}")
        } else {
            format!("verification round {r}")
        });
    }
    out
}

fn usage_text(r: &Value) -> String {
    let mut out = String::new();
    for p in r["providers"].as_array().into_iter().flatten() {
        let g = |k: &str| p[k].as_str().unwrap_or("");
        out.push_str(&format!(
            "{} ({}, {}): {} of {} sessions{}\n",
            g("name"),
            g("adapter"),
            g("billing"),
            p["sessionsUsed"].as_u64().unwrap_or(0),
            p["sessionsLimit"].as_u64().unwrap_or(0),
            if p["hasSnapshot"].as_bool() == Some(true) {
                format!(", {}", g("age"))
            } else {
                ", nothing reported yet".into()
            }
        ));
        for w in p["windows"].as_array().into_iter().flatten() {
            let line = if w["reported"].as_bool() == Some(true) {
                let pct = if w["hasPercent"].as_bool() == Some(true) {
                    format!("{}%", w["percent"].as_f64().unwrap_or(0.0).round())
                } else {
                    "no percentage reported".into()
                };
                format!(
                    "{pct}, {}, {}{}",
                    w["state"].as_str().unwrap_or("ok"),
                    w["resetsText"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("no reset reported"),
                    w["trend"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map_or(String::new(), |t| format!(" ({t})"))
                )
            } else {
                "not reported yet".into()
            };
            out.push_str(&format!(
                "  {}: {line}\n",
                w["label"].as_str().unwrap_or("?")
            ));
        }
        // Index the Value, not its Map: a field left out (proto JSON drops false and zero)
        // reads as null instead of panicking.
        if let Some(s) = Some(&p["spend"]).filter(|s| s["hasSpend"].as_bool() == Some(true)) {
            let f = |k: &str| s[k].as_f64().unwrap_or(0.0);
            let budget = if s["hasBudget"].as_bool() == Some(true) {
                format!(" of ${:.2} monthly budget", f("budgetUsd"))
            } else {
                String::new()
            };
            out.push_str(&format!(
                "  spend: ${:.2} today, ${:.2} this week, ${:.2} this month{budget} ({})\n",
                f("todayUsd"),
                f("weekUsd"),
                f("monthUsd"),
                s["age"].as_str().unwrap_or("")
            ));
        } else if g("billing") == "api" {
            out.push_str("  spend: nothing reported yet\n");
        }
        for k in ["overageText", "blockedText"] {
            if !g(k).is_empty() {
                out.push_str(&format!("  {}\n", g(k)));
            }
        }
        for (key, fallback) in [("tokensWindow", ""), ("tokensWeek", "")] {
            let t = &p[key];
            let has = ["byProject", "byModel", "topTasks"]
                .iter()
                .any(|k| t[*k].as_array().is_some_and(|a| !a.is_empty()));
            if has {
                out.push_str(&format!(
                    "  tokens, {}:{fallback}\n",
                    t["period"].as_str().unwrap_or("")
                ));
                tokens_text(t, &mut out);
            }
        }
        out.push_str(&format!("  doing: {}\n", g("doing")));
    }
    if out.is_empty() {
        out.push_str("no provider accounts\n");
    }
    out
}

/// The base-branch CI watch of one project, as `mason status` prints it.
fn print_ci_watch(project: &str, w: &Value) {
    let list = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let watched = list(&w["workflows"]);
    println!(
        "ci watch for {project}: {}{}{}",
        if watched.is_empty() {
            "no workflow seen yet".to_string()
        } else {
            format!("watching {watched}")
        },
        w["gate"]
            .as_str()
            .map_or(String::new(), |g| format!("; gate {g}")),
        if w["excluded"].as_array().is_some_and(|e| !e.is_empty()) {
            format!("; excluding {}", list(&w["excluded"]))
        } else {
            String::new()
        }
    );
    if let Some(e) = w["error"].as_str() {
        println!("  CANNOT LOOK: {e}");
    }
    for line in w["excluded_failing"].as_array().into_iter().flatten() {
        println!("  {}", line.as_str().unwrap_or("?"));
    }
    if let Some(f) = w["freeze"].as_object() {
        println!(
            "  LANDING FROZEN: {} (fix task #{})",
            f["reason"].as_str().unwrap_or("?"),
            f["fix_task"]
        );
    }
    for p in w["pending"].as_array().into_iter().flatten() {
        println!(
            "  red, waiting for agreement: {} ({} of {} runs)",
            p["job"].as_str().unwrap_or("?"),
            p["red_runs"],
            p["agreement"]
        );
    }
    for h in w["held_back"].as_array().into_iter().flatten() {
        println!("  {}", h["text"].as_str().unwrap_or("?"));
    }
    if let Some(t) = w["unconfirmed_text"].as_str() {
        println!("  {t}");
    }
    for t in w["timeouts"].as_array().into_iter().flatten() {
        println!(
            "  hit its time limit: {} ({} of {} runs{})",
            t["job"].as_str().unwrap_or("?"),
            t["timed_out_runs"],
            t["agreement"],
            if t["filed"] == true { ", filed" } else { "" }
        );
    }
    for f in w["filed"].as_array().into_iter().flatten().take(5) {
        println!(
            "  filed: {} as {}{}{}",
            f["job"].as_str().unwrap_or("?"),
            f["task"]
                .as_u64()
                .map_or("no task".to_string(), |t| format!("#{t}")),
            if f["urgent"] == true { " (urgent)" } else { "" },
            if f["proposed"] == true {
                " (proposed)"
            } else if f["auto"] == true {
                " (auto-approved: cancel it if it is wrong)"
            } else {
                ""
            },
        );
    }
}

// The fake provider is a unix shell script, so these tests only build on unix.
#[cfg(all(test, unix))]
mod open_session_tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    /// A fake provider binary that records its cwd and arguments.
    fn fake(dir: &std::path::Path, name: &str) -> String {
        let p = dir.join(name);
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\npwd -P > '{d}/{name}.cwd'\necho \"$@\" > '{d}/{name}.args'\n",
                d = dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.display().to_string()
    }

    /// Run the session, retrying only when the fake never ran (it writes
    /// `<provider>.cwd` first) and the spawn failed with 127: a spawn racing a
    /// sibling test's fork can fail with ETXTBSY.
    fn run_retrying(s: &serde_json::Value, dir: &std::path::Path, provider: &str) -> i32 {
        let mut code = run_session(s);
        for _ in 0..50 {
            if code != 127 || dir.join(format!("{provider}.cwd")).exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            code = run_session(s);
        }
        code
    }

    fn check(provider: &str, resume: &str) {
        let d = tempfile::tempdir().unwrap();
        let wt = d.path().join("wt");
        std::fs::create_dir(&wt).unwrap();
        let bin = fake(d.path(), provider);
        let s = json!({"worktree": wt, "provider": provider, "session": "sid-1",
            "argv": [bin, resume, "sid-1"]});
        assert_eq!(run_retrying(&s, d.path(), provider), 0);
        let cwd = std::fs::read_to_string(d.path().join(format!("{provider}.cwd"))).unwrap();
        assert_eq!(cwd.trim(), wt.canonicalize().unwrap().display().to_string());
        let args = std::fs::read_to_string(d.path().join(format!("{provider}.args"))).unwrap();
        assert_eq!(args.trim(), format!("{resume} sid-1"));
    }

    #[test]
    fn open_resumes_a_claude_session_in_the_worktree() {
        check("claude", "--resume");
    }

    #[test]
    fn open_resumes_a_codex_session_in_the_worktree() {
        check("codex", "resume");
    }

    #[test]
    fn open_without_a_session_starts_a_fresh_one() {
        let d = tempfile::tempdir().unwrap();
        let bin = fake(d.path(), "codex");
        let s = json!({"worktree": d.path(), "provider": "codex", "session": null, "argv": [bin]});
        assert_eq!(run_retrying(&s, d.path(), "codex"), 0);
        let args = std::fs::read_to_string(d.path().join("codex.args")).unwrap();
        assert_eq!(args.trim(), "");
    }
}

/// "7 agents: 2 working, 5 waiting on GitHub checks" from `mason status --json`; `None` when no
/// agent has a state.
fn agents_line(s: &Value) -> Option<String> {
    // (state, place, queued): `queued` when the agent's check waits in a queue (#1524).
    let states: Vec<(&str, &str, bool)> = s["active"]
        .as_array()?
        .iter()
        .filter_map(|a| {
            Some((
                a["state"].as_str()?,
                a["where"].as_str().unwrap_or(""),
                a["queue"].as_str().is_some_and(|q| !q.is_empty()),
            ))
        })
        .collect();
    if states.is_empty() {
        return None;
    }
    let n = |f: &dyn Fn(&(&str, &str, bool)) -> bool| states.iter().filter(|x| f(x)).count();
    let check = |x: &(&str, &str, bool)| x.0 == "waiting_check";
    let mut parts = vec![];
    for (c, w) in [
        (n(&|x| x.0 == "working"), "working".to_string()),
        (
            n(&|x| check(x) && !x.2 && x.1 == "github"),
            "waiting on GitHub checks".to_string(),
        ),
        (
            n(&|x| check(x) && !x.2 && x.1.starts_with("node:")),
            "waiting on checks on nodes".to_string(),
        ),
        (
            n(&|x| check(x) && !x.2 && x.1 != "github" && !x.1.starts_with("node:")),
            "waiting on checks here".to_string(),
        ),
        (n(&|x| check(x) && x.2), "queued for a check".to_string()),
        (
            n(&|x| x.0 == "waiting_slot"),
            "waiting for a slot".to_string(),
        ),
    ] {
        if c > 0 {
            parts.push(format!("{c} {w}"));
        }
    }
    let total = states.len();
    Some(format!(
        "{total} agent{}: {}",
        if total == 1 { "" } else { "s" },
        parts.join(", ")
    ))
}

/// The line `mason debt run` prints for the route's answer, and its exit code: 0 when the debt
/// was queued or is paid, 1 when the request was refused.
fn debt_run_report(id: u64, r: &Value) -> (String, i32) {
    let detail = r["detail"].as_str().unwrap_or("");
    if let Some(t) = r["repay_task"].as_u64() {
        let line = if r["filed"] == json!(true) {
            format!("debt #{id}: filed repay task #{t}; it runs at the test step like any task (`mason task show {t}`)")
        } else {
            format!("debt #{id}: repay task #{t} is already open (`mason task show {t}`)")
        };
        return (line, 0);
    }
    if r["queued"] == json!(true) {
        let line = if r["running"] == json!(true) {
            format!("debt #{id} is being paid now; `mason debt list` shows how it goes")
        } else {
            let ahead = r["ahead"].as_u64().unwrap_or(0);
            format!("debt #{id} queued: {ahead} ahead of it; `mason debt list` shows how it goes")
        };
        return (line, 0);
    }
    (detail.to_string(), i32::from(r["paid"] != json!(true)))
}

/// "13 of 16 runners: 7 checks, 4 test steps, 2 debts" from the `remote` of `mason status
/// --json`; `None` when nothing is out.
fn github_line(r: &Value) -> Option<String> {
    if r.is_null() {
        return None;
    }
    let pool = |name: &str| {
        r["pools"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["name"] == name)
            .map(|p| {
                (
                    p["used"].as_u64().unwrap_or(0),
                    p["limit"].as_u64().unwrap_or(0),
                )
            })
    };
    let mut parts = vec![];
    for (k, one, many) in [
        ("checks", "check", "checks"),
        ("test_steps", "test step", "test steps"),
        ("batches", "batch", "batches"),
        ("debts", "debt", "debts"),
    ] {
        let n = r[k].as_u64().unwrap_or(0);
        if n > 0 {
            parts.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    }
    let head = match pool("gha") {
        Some((u, l)) => format!("{u} of {l} runners"),
        None => "runners".to_string(),
    };
    let mac = pool("gha-macos")
        .filter(|(u, _)| *u > 0)
        .map(|(u, l)| format!("; macOS {u} of {l}"))
        .unwrap_or_default();
    let mut line = format!("{head}: {}{mac}", parts.join(", "));
    if let Some(t) = resources::github_jobs_text(&r["github"]) {
        line.push_str(&format!("; {t}"));
    }
    for h in r["stale_holds"].as_array().into_iter().flatten() {
        line.push_str(&format!(
            "; stale hold {} ({})",
            h["label"].as_str().unwrap_or("?"),
            h["why"].as_str().unwrap_or("?")
        ));
    }
    Some(line)
}

/// The `--for` of an account hold in seconds; none holds until it is released.
fn hold_secs(v: Option<String>) -> Result<Option<u64>, String> {
    v.map(|v| {
        mason_definition::model::parse_duration(&v)
            .map(|d| d.as_secs())
            .ok_or_else(|| format!("--for {v:?}: say a length such as 2h or 30m"))
    })
    .transpose()
}

/// When a hold of `for_s` seconds that starts at `now` (ms since the epoch) ends.
fn hold_ends_text(for_s: Option<u64>, now: u64) -> String {
    match for_s {
        Some(s) => {
            let end = now.saturating_add(s.saturating_mul(1000));
            format!("until {} ({})", local_clock(end), ago_until(end, now))
        }
        None => "until it is released".into(),
    }
}

/// `--for 4h` as whole hours, 1 to 168 (the daemon limits it again).
fn standing_hours(v: &str) -> Result<u64, String> {
    let secs = mason_definition::model::parse_duration(v)
        .map(|d| d.as_secs())
        .ok_or_else(|| format!("--for {v:?}: say a length such as 4h"))?;
    if secs % 3600 != 0 || !(1..=168).contains(&(secs / 3600)) {
        return Err(
            "--for wants whole hours from 1h to 168h (7 days); use --until-off for no end".into(),
        );
    }
    Ok(secs / 3600)
}

/// One line for a project's standing approval as the daemon returns it.
fn standing_text(project: &str, r: &Value, now: u64) -> String {
    if r["on"].as_bool() != Some(true) {
        return format!("{project}: no standing approval; protected-file changes ask the owner");
    }
    let by = r["by"].as_str().unwrap_or("?");
    match r["expires_at"].as_u64() {
        Some(e) => format!(
            "{project}: protected-file changes are allowed, set by {by}, ends {}",
            ago_until(e, now)
        ),
        None => format!(
            "{project}: protected-file changes are allowed, set by {by}, until you turn it off (`mason approve-protected-always --off`)"
        ),
    }
}

/// One line for a project's testing pause as the daemon reports it (#2811).
fn testing_pause_text(project: &str, r: &Value) -> String {
    match r["state"].as_str() {
        Some("on") => format!(
            "{project}: testing pause #{} is on (scope {}, set {}, by {}): {} of {} landed, {} left; \
             ends {}",
            r["id"],
            r["scope"].as_str().unwrap_or("?"),
            r["set"].as_str().unwrap_or("?"),
            r["by"].as_str().unwrap_or("?"),
            r["landed"],
            r["set_size"],
            r["left"],
            ago_until(r["expires_at"].as_u64().unwrap_or(0), now_ms())
        ),
        Some("ended") => format!(
            "{project}: testing pause #{} ended ({}): {} of {} landed, {} left",
            r["id"],
            r["end_reason"].as_str().unwrap_or("?"),
            r["landed"],
            r["set_size"],
            r["left"]
        ),
        _ => format!("{project}: no testing pause"),
    }
}

/// Name this user as the actor for an owner-only act, unless `--as` or the
/// environment already named one.
fn act_as_owner() {
    if std::env::var("MASON_AS").is_err() {
        if let Ok(u) = std::env::var("USER") {
            std::env::set_var("MASON_AS", u);
        }
    }
}

/// The owner's identity as the daemon's default owner list takes it: MASON_AS, else USER,
/// else LOGNAME, else "owner".
fn owner_identity() -> String {
    ["MASON_AS", "USER", "LOGNAME"]
        .iter()
        .find_map(|k| std::env::var(k).ok())
        .unwrap_or_else(|| "owner".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Args {
        Args {
            rest: line.split(' ').map(String::from).collect(),
        }
    }

    #[test]
    fn answer_refuses_an_unknown_option_and_keeps_a_reason() {
        // As `main` reads `task answer 2 ...` once the words before the answer are taken.
        let mut a = args("1 --reason why");
        assert_eq!(
            answer_words(&mut a, vec![]),
            Ok((Some("why".into()), vec!["1".into()]))
        );
        let e = answer_words(&mut args("1 --force"), vec![]).unwrap_err();
        assert!(e.contains("\"--force\""), "{e}");
        let mut quoted = Args {
            rest: vec!["--force is wrong".into()],
        };
        assert_eq!(
            answer_words(&mut quoted, vec![]).unwrap().1,
            ["--force is wrong"]
        );
        let mut line = args("task answer 2 -- use --json --reason").rest;
        let literal = split_answer_literal(&mut line);
        assert_eq!(line, ["task", "answer", "2"]);
        assert_eq!(
            answer_words(&mut args("x"), literal).unwrap().1,
            ["x", "use", "--json", "--reason"]
        );
    }

    #[test]
    fn a_reason_before_the_command_reaches_every_command_that_records_one() {
        for command in [
            "task skip 1",
            "task hold 1",
            "task land-now 1",
            "task force 1",
            "task reject 1",
            "proposal reject 1",
            "testing-pause start",
            "express on",
            "landing abandon 1",
            "account hold x",
        ] {
            std::env::remove_var("MASON_REASON");
            let mut a = args(&format!("--reason R {command}"));
            take_globals(&mut a);
            assert_eq!(own_reason(&mut a), "R", "{command}");
        }
        std::env::remove_var("MASON_REASON");
        // A command that reads the option by itself loses a reason written before it: only
        // `take_globals`, `own_reason` and `answer_words` may.
        let needle = concat!(".opt(", "\"--reason\")");
        assert_eq!(include_str!("main.rs").matches(needle).count(), 3);
    }

    #[test]
    fn a_hold_with_an_unreadable_time_is_refused() {
        for bad in ["2hr", "soon", "0h", ""] {
            let e = hold_secs(Some(bad.into())).unwrap_err();
            assert!(e.contains(&format!("{bad:?}")), "{e}");
        }
        assert_eq!(hold_secs(Some("2h".into())), Ok(Some(7200)));
        assert_eq!(hold_secs(None), Ok(None));
        let ends = hold_ends_text(Some(7200), 0);
        assert!(ends.ends_with("(in 2h)"), "{ends}");
        assert_eq!(hold_ends_text(None, 0), "until it is released");
    }
}

#[cfg(test)]
mod answer_tests {
    use super::answer_text;

    #[test]
    fn lift_post_land_keeps_a_multi_word_reason() {
        let line = [
            "landing",
            "lift-post-land",
            "--project",
            "P",
            "--reason",
            "two words",
        ];
        let mut a = super::Args {
            rest: line.iter().map(|s| s.to_string()).collect(),
        };
        super::take_globals(&mut a);
        assert_eq!(a.pos().as_deref(), Some("landing"));
        assert_eq!(a.pos().as_deref(), Some("lift-post-land"));
        assert_eq!(a.opt("--project").as_deref(), Some("P"));
        let reason = super::own_reason(&mut a);
        assert!(a.rest.is_empty(), "{:?}", a.rest);
        assert_eq!(
            super::lift_post_land_body(&reason),
            serde_json::json!({"reason": "two words"})
        );
    }

    #[test]
    fn a_list_of_options_is_one_answer() {
        assert_eq!(answer_text(&["1,3".to_string()]), "1,3");
        assert_eq!(answer_text(&["1".to_string(), "3".to_string()]), "1 3");
        let mut a = super::Args {
            rest: vec!["12".into(), "1,3".into(), "--as".into(), "me".into()],
        };
        assert_eq!(super::task_id(&mut a), 12);
        assert_eq!(a.opt("--as").as_deref(), Some("me"));
        assert_eq!(answer_text(&a.rest), "1,3");
    }

    #[test]
    fn task_show_lists_what_a_run_tried_under_it() {
        let t = serde_json::json!({
            "steps": [
                {"run": 3, "name": "develop", "launches": [{"kind": "launch", "display": "m"}]},
                {"run": 4, "name": "test", "launches": []},
                {"run": 5, "name": "develop", "launches": []},
            ],
            "tried": [
                {"run": 5, "step": "develop", "tried": [{"approach": "a cache", "why_dropped": "stale\u{1b}[2J"}]},
                {"run": 3, "step": "develop", "tried": [{"approach": "a lock", "why_dropped": "deadlock"}]},
            ],
        });
        let lines = super::run_lines(&t);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].starts_with("  run 3"), "{lines:?}");
        assert_eq!(lines[1], "    tried   a lock (dropped: deadlock)");
        assert!(lines[2].starts_with("  run 5") && lines[2].ends_with("develop"));
        assert_eq!(lines[3], "    tried   a cache (dropped: stale [2J)");
    }

    #[test]
    fn task_show_and_self_print_the_reviewers_verdict() {
        let t = serde_json::json!({"review": {
            "task": 7, "verdict": "object", "model": "strong", "summary": "Lowers a threshold.",
            "concerns": ["drops from 3 to 1"], "recommendation": "send it back",
            "status": "waiting for the owner", "at": 1,
        }});
        let lines = super::review_lines(&t);
        assert_eq!(
            lines,
            vec![
                "  reviewer  object (strong), waiting for the owner: Lowers a threshold.",
                "            concern: drops from 3 to 1",
                "            recommends: send it back",
            ]
        );
        assert!(super::review_lines(&serde_json::json!({"review": null})).is_empty());
        let s = super::review_summary_lines(&serde_json::json!({
            "open": [t["review"].clone()],
            "approved": [{"task": 8, "model": "strong", "summary": "Adds a field."}],
        }));
        assert!(
            s[0].starts_with("task #7") && s[0].contains("REVIEWER OBJECT (strong)"),
            "{s:?}"
        );
        assert_eq!(
            s[2],
            "1 protected change(s) approved by the reviewer in the last 7 days"
        );
        assert_eq!(
            s[3],
            "task #8    approved by reviewer (strong): Adds a field."
        );
    }

    #[test]
    fn agents_and_github_lines() {
        let a = |state: &str, place: &str| serde_json::json!({"state": state, "where": place});
        let mut active = vec![a("working", ""), a("working", "")];
        active.extend((0..5).map(|_| a("waiting_check", "github")));
        let s = serde_json::json!({"active": active});
        assert_eq!(
            super::agents_line(&s).as_deref(),
            Some("7 agents: 2 working, 5 waiting on GitHub checks")
        );
        assert_eq!(super::agents_line(&serde_json::json!({"active": []})), None);
        // A check queued for a runner is counted as queued, never as "here" (#1524).
        let q = serde_json::json!({"state": "waiting_check", "where": "github", "queue": "a GitHub runner"});
        let h = serde_json::json!({"state": "waiting_check", "where": "here"});
        assert_eq!(
            super::agents_line(&serde_json::json!({"active": [q, h]})).as_deref(),
            Some("2 agents: 1 waiting on checks here, 1 queued for a check")
        );
        let r = serde_json::json!({
            "pools": [{"name": "gha", "used": 13, "limit": 16}, {"name": "gha-macos", "used": 2, "limit": 4}],
            "checks": 7, "test_steps": 4, "batches": 0, "debts": 2,
        });
        assert_eq!(
            super::github_line(&r).as_deref(),
            Some("13 of 16 runners: 7 checks, 4 test steps, 2 debts; macOS 2 of 4")
        );
        assert_eq!(super::github_line(&serde_json::Value::Null), None);
    }

    #[test]
    fn gha_line_shows_github_jobs_next_to_held_units_and_lists_mismatches() {
        let r = serde_json::json!({
            "pools": [{"name": "gha", "used": 19, "limit": 20}],
            "checks": 3, "test_steps": 0, "batches": 0, "debts": 0,
            "github": {
                "running": 19, "queued": 2, "held": 19,
                "mismatches": ["run 7 (#9 check): held 8, jobs 3"],
                "unowned": ["unowned run 9: 2 jobs"],
            },
        });
        let line = super::github_line(&r).unwrap();
        assert!(
            line.contains("GitHub: 19 jobs running, 2 queued (MASON's runs); held 19"),
            "{line}"
        );
        assert!(line.contains("run 7 (#9 check): held 8, jobs 3"), "{line}");
        assert!(line.contains("unowned run 9: 2 jobs"), "{line}");
        assert!(!line.contains("confirms"), "{line}");
    }
}

#[cfg(test)]
mod debt_run_report_tests {
    use super::debt_run_report;
    use serde_json::json;

    #[test]
    fn queued_exits_zero_with_the_hint() {
        let (line, code) = debt_run_report(
            4,
            &json!({"queued": true, "ahead": 2, "detail": "queued: 2 ahead of it"}),
        );
        assert_eq!(code, 0);
        assert_eq!(
            line,
            "debt #4 queued: 2 ahead of it; `mason debt list` shows how it goes"
        );
    }

    #[test]
    fn a_repay_task_is_named_filed_or_open() {
        let (line, code) = debt_run_report(4, &json!({"repay_task": 9, "filed": true}));
        assert_eq!(code, 0);
        assert!(line.contains("filed repay task #9"), "{line}");
        let (line, _) = debt_run_report(4, &json!({"repay_task": 9, "filed": false}));
        assert!(line.contains("repay task #9 is already open"), "{line}");
    }

    #[test]
    fn paid_exits_zero_and_a_refusal_exits_one() {
        let (line, code) = debt_run_report(4, &json!({"paid": true, "detail": "already paid"}));
        assert_eq!((line.as_str(), code), ("already paid", 0));
        let (line, code) = debt_run_report(9, &json!({"paid": false, "detail": "no such debt"}));
        assert_eq!((line.as_str(), code), ("no such debt", 1));
    }
}

#[cfg(test)]
mod notice_tests {
    use super::split_notice;

    #[test]
    fn a_notice_is_project_slash_name() {
        assert_eq!(
            split_notice("star/horizon-review"),
            Some(("star", "horizon-review"))
        );
        for bad in ["star", "/x", "star/", "a/b/c", ""] {
            assert_eq!(split_notice(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod act_as_owner_tests {
    #[test]
    fn act_as_owner_fills_only_an_unset_identity() {
        std::env::set_var("USER", "someone");
        std::env::remove_var("MASON_AS");
        super::act_as_owner();
        assert_eq!(std::env::var("MASON_AS").unwrap(), "someone");
        std::env::set_var("MASON_AS", "named");
        super::act_as_owner();
        assert_eq!(std::env::var("MASON_AS").unwrap(), "named");
    }
}

#[cfg(test)]
mod owner_identity_tests {
    #[test]
    fn owner_identity_follows_the_daemon_default_order() {
        for k in ["MASON_AS", "USER", "LOGNAME"] {
            std::env::remove_var(k);
        }
        assert_eq!(super::owner_identity(), "owner");
        std::env::set_var("USER", "u");
        assert_eq!(super::owner_identity(), "u");
    }
}

#[cfg(test)]
mod ago_until_tests {
    use super::ago_until;

    #[test]
    fn an_expiry_is_rounded_up_never_cut_to_the_hour_below() {
        let now = 1_700_000_000_000;
        let after = |s: u64| ago_until(now + s * 1000, now);
        assert_eq!(after(2 * 3600 - 1), "in 2h");
        assert_eq!(ago_until(now + 2 * 3_600_000 - 1, now), "in 2h");
        assert_eq!(after(59 * 60 + 30), "in 1h");
        assert_eq!(after(2 * 3600 + 59 * 60), "in 2h 59m");
        assert_eq!(after(3600 + 1), "in 1h 1m");
        assert_eq!(after(59 * 60), "in 59m");
        assert_eq!(after(1), "in 1m");
        assert_eq!(after(0), "in 0m");
        assert_eq!(ago_until(now - 5000, now), "in 0m");
        assert_eq!(after(47 * 3600 + 59 * 60), "in 47h 59m");
        assert_eq!(after(48 * 3600), "in 2d");
        assert_eq!(after(48 * 3600 + 1), "in 3d");
    }
}

#[cfg(test)]
mod triage_did_tests {
    use super::triage_did;

    #[test]
    fn a_suggestion_says_would_and_the_session_says_triage() {
        assert_eq!(triage_did("answer"), "would answer");
        assert_eq!(triage_did("close"), "would close");
        assert_eq!(triage_did("escalate"), "would escalate");
        assert_eq!(triage_did("answered"), "triage answered");
        assert_eq!(triage_did("escalated"), "triage escalated");
    }
}

#[cfg(test)]
mod owner_steps_tests {
    use super::owner_steps_lines;
    use super::who_marker;

    #[test]
    fn who_marks_owner_options_only() {
        assert_eq!(who_marker("owner"), " [you]");
        assert_eq!(who_marker("both"), " [you + MASON]");
        assert_eq!(who_marker("mason"), "");
        assert_eq!(who_marker(""), "");
    }
    use serde_json::json;

    #[test]
    fn task_show_prints_an_options_owner_steps_under_it() {
        let none = json!({"label": "Leave it", "recommended": false});
        assert!(owner_steps_lines(&none).is_empty());
        let o = json!({"label": "Fix", "steps_version": 2, "owner_steps": [
            {"host": "marmot", "dir": "~/x", "run": "launchctl kickstart -k x", "why": "down", "expect": "ok"},
            {"host": "coordinator", "run": "mason update", "why": "pick it up"}]});
        let text = owner_steps_lines(&o).join("\n");
        assert!(text.contains("version 2"), "{text}");
        assert!(
            text.contains("1) on marmot in ~/x: launchctl kickstart -k x"),
            "{text}"
        );
        assert!(
            text.contains("why: down") && text.contains("expect: ok"),
            "{text}"
        );
        assert!(text.contains("2) on coordinator: mason update"), "{text}");
    }
}

/// The task's LLM use against its limits (task 2171).
fn print_budget(id: u64, b: &Value) {
    let line = |name: &str, used: &Value, max: &Value| {
        let m = max.as_u64().unwrap_or(0);
        if m == 0 {
            println!("  budget    {name}: {used} (no limit)");
        } else {
            println!("  budget    {name}: {used} of {m}");
        }
    };
    println!(
        "Task #{id} budget{}{}",
        match b["raises"].as_u64().unwrap_or(0) {
            0 => String::new(),
            n => format!(" (raised {n}x)"),
        },
        if b["held"].as_bool() == Some(true) {
            ", held for the owner"
        } else {
            ""
        }
    );
    line("sessions", &b["sessions"], &b["max_sessions"]);
    line("fresh tokens", &b["fresh_tokens"], &b["max_fresh_tokens"]);
    line("total tokens", &b["total_tokens"], &b["max_total_tokens"]);
}

#[cfg(test)]
mod challenge_tests {
    use super::challenge_line;
    use serde_json::json;

    #[test]
    fn the_challenger_line_reports_agreement_and_owner_disagreement() {
        let l = challenge_line(
            &json!({"challenged": 5, "holds": 3, "refuted": 1, "failed": 1,
            "agreement_rate": 0.75, "refuted_answered": 1, "refuted_owner_differed": 1}),
        );
        assert!(l.contains("5 cards challenged"), "{l}");
        assert!(l.contains("(75% agreement)"), "{l}");
        assert!(
            l.contains("chose otherwise than the recommendation 1 times"),
            "{l}"
        );
        assert!(challenge_line(&json!(null)).is_empty());
    }
}

#[cfg(test)]
mod nightly_lift_gone_tests {
    use super::*;

    /// #3744: there is no nightly hold, so there is no command to lift it.
    #[test]
    fn the_help_offers_no_nightly_lift() {
        assert!(!HELP.contains("nightly-lift"));
        assert!(!HELP.contains("nightly hold"));
    }
}

#[cfg(test)]
mod landing_progress_tests {
    use super::*;

    #[test]
    fn the_step_figure_detail_wait_and_round_print_as_lines() {
        let b = json!({
            "step": {
                "progress": {"done": 2, "total": 5, "unit": "split runs", "approximate": true},
                "detail": "split run 2 of ~5",
                "waiting": "",
            },
            "verify_round": 1,
            "round_limit": 9,
        });
        assert_eq!(
            landing_step_progress(&b),
            [
                "2 of ~5 split runs",
                "split run 2 of ~5",
                "verification round 1 of at most 9"
            ]
        );
        assert!(landing_step_progress(&json!({"step": null})).is_empty());
    }

    /// #2659: the step line carries the usual time of the step.
    #[test]
    fn stuck_step_line_shows_the_time_in_the_step_against_its_usual_time() {
        let b = json!({
            "step_line": "step 2 of 9: merging (round 1)",
            "step": {"entered_ms": 1, "typical_ms": 240_000},
            "stuck_step": "merging",
        });
        let line = landing_step_line(&b).unwrap();
        assert!(
            line.starts_with("step 2 of 9: merging (round 1), "),
            "{line}"
        );
        assert!(line.ends_with(" min (usually 4 min)"), "{line}");
        let none = json!({"step_line": "step 2 of 9: merging", "step": {"entered_ms": 1}});
        assert!(!landing_step_line(&none).unwrap().contains("usually"));
    }

    #[test]
    fn the_known_red_set_lists_its_tests_under_verbose() {
        let p = serde_json::json!({"develop_red": {"line": "develop red at abc: 1 test (fix #3)",
            "tests": [{"suite": "u", "test": "a::b", "first_base": "0123456789abcdef", "fix": "task #3"}]}});
        assert_eq!(
            develop_red_lines(&p, false),
            vec!["develop red at abc: 1 test (fix #3)"]
        );
        assert_eq!(
            develop_red_lines(&p, true)[1],
            "  a::b [u]: first base 0123456789, fix: task #3"
        );
        assert!(develop_red_lines(&serde_json::json!({"develop_red": null}), true).is_empty());

        let mut p = p;
        p["develop_confirming"] = serde_json::json!({"line": "1 fixed test being confirmed on develop (#4 17/20)",
            "tests": [{"suite": "u", "test": "c::d", "fix": "task #4", "passes": 17, "needed": 20}]});
        assert_eq!(
            develop_red_lines(&p, false),
            vec![
                "develop red at abc: 1 test (fix #3)",
                "1 fixed test being confirmed on develop (#4 17/20)"
            ]
        );
        assert_eq!(
            develop_red_lines(&p, true)[3],
            "  c::d [u]: 17/20 passes, fix: task #4"
        );
        p["develop_red"] = serde_json::Value::Null;
        assert_eq!(develop_red_lines(&p, false).len(), 1);

        p["develop_flaky"] = serde_json::json!({
            "line": "1 flaky test being fixed on develop (#5)",
            "tests": [{"suite": "u", "test": "e::f", "flakes": 3, "last_seen_ms": 0,
                "fix_task": 5, "fix_state": "queued", "cause": "race", "by_person": false},
                {"suite": "u", "test": "g::h", "flakes": 0, "last_seen_ms": 0,
                "fix_task": 0, "fix_state": "", "cause": "unknown", "by_person": true}]});
        assert_eq!(
            develop_red_lines(&p, false),
            vec![
                "1 flaky test being fixed on develop (#5)",
                "1 fixed test being confirmed on develop (#4 17/20)"
            ]
        );
        let all = develop_red_lines(&p, true);
        assert_eq!(
            all[1],
            "  e::f [u]: flaked 3 times in 7 days, last seen not recorded, fix: #5 (queued), cause: race"
        );
        assert_eq!(
            all[2],
            "  g::h [u]: flaked 0 times in 7 days, last seen not recorded, fix: none, cause: unknown, quarantined by a person"
        );
    }

    #[test]
    fn the_landing_lines_show_the_estimates() {
        let b = json!({"eta_text": "lands ~07:25 if green, +~40 min per red round"});
        assert_eq!(
            landing_eta_line(&b).as_deref(),
            Some("lands ~07:25 if green, +~40 min per red round")
        );
        assert_eq!(landing_eta_line(&json!({"eta_text": ""})), None);
        let p = json!({
            "queue_eta": [{"tasks": [4, 5], "lands_text": "lands ~09:10"}, {"tasks": [6], "lands_text": ""}],
            "eta_accuracy": "estimates: batches landed a median of 5 min late (last 8)",
        });
        assert_eq!(
            landing_queue_eta_lines(&p),
            [
                "queued #4, #5: lands ~09:10",
                "estimates: batches landed a median of 5 min late (last 8)"
            ]
        );
    }
}
