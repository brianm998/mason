<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4808: an errand session does what a question would ask of the owner

## Decision

- A read-only `errand` session, light tier, ten minutes, tries a question first when its
  recommended option has `owner_steps` (before the card is raised) or when triage's verdict is
  `errand` (after it is raised).
- It ends with `done` (the asking agent gets the answer, marked as the pipeline's, with what was
  run), `cannot` (the card says `tried: ...`) or `decision` (the card is untouched).
- No session for: a topic `triageguard` keeps for the owner, a card MASON added its own options
  to, the review-cap and budget cards, a task over its budget, or a project with
  `[triage] answer = false`. Its words are held to the same guard as triage's answer.
- One session per question of a task, 20 per project per local day.

## Tools

`submit_errand`, `report_progress`, `read_host`, `fetch_ci`, `git_read`, `task_state`,
`batch_state`, `node_state`, and `run_workflow` and `run_script` under the project's own limits.
It has no tool that writes, installs, edits a registration or approves.

`read_host` runs on the coordinator, without a shell, exactly these:

| Command | Limit |
|---|---|
| `exists <path>` | present or absent |
| `sha256 <path>` | a regular file |
| `tail <path> [lines]` | `.log`, `.out`, `.txt`; 200 lines and 8 KB; scrubbed |
| `xcode-select -p` | |
| `git --version`, `gh --version`, `cargo --version`, `swift --version`, `xcodebuild -version`, `java --version` | 20 s |
| `mason project show` | the asking project's registration; lines that name a secret are left out |
| `mason schedule list` | the project's schedules |

A path is absolute, has no `..`, and after its links are followed lies under the asking project's
checkout or MASON's data folder. A file whose name there has `token`, `secret`, `password`,
`credential`, `key`, `daemon.json` or `.env` is refused.

## Not chosen

- Running `read_host` on a node: it needs a new request in the node protocol. A node is read with
  `node_state`, or by a script the project lets `run_script` run there.
- Runs from the triage path: a run is waited for by the asking step, and on that path the step has
  already ended, so the errand there only reads.
- A shell with an allowlist: parsing what a shell would do is not a boundary.
