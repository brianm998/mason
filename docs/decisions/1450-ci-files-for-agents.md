# 1450: MASON fetches CI logs and artifacts for agents

Status: proposed (a new agent tool widens what an agent can reach, so it waits for the owner).

## Context
An agent fixing a CI red often saw only the end of a job log, while the failing tests were named
in the full log or in an artifact. With no network and no GitHub token it asked the owner to
download files by hand (star #1458, twice on 2026-11-29).

## Decision
- A tool, `fetch_ci`, in explore and develop sessions: `run`, and `artifact` or `job` (neither:
  the run's jobs and artifacts). MASON downloads with its own token into `<task folder>/ci` and
  answers with paths. The agent gets files, not credentials or a network.
- A task sent back by a landing's CI or pull-request red, and a task the base-branch watch or a
  scheduled CI run files for a red, start with the failed jobs' whole logs saved there; the
  feedback (landing) and the prompt (all) name them.
- Bounds:
  - Only the repository in the project's `[ci]` (`github-actions`), else its GitHub `[host]`.
    The tool takes no repository; a run address naming another is refused before any request.
    A job must be one of the run's.
  - `[ci] fetch_file_mb` (50) per download and per unpacked file; `[ci] fetch_task_mb` (200) per
    task. A download is cut off at the limit as it arrives.
  - The zip is read by MASON itself. An entry that would leave its folder refuses the whole
    archive; links and special files are never written; files are created new. Deflated entries
    go through the system `gzip`, so no crate is added and no name reaches another program.
  - Redirects are followed once, to `https` (`http` only when the API is), without the token.
    Errors name no address. Any copy of the token in a fetched file or an answer is replaced.
  - Requests go through the GitHub request path and count against its budget (caller
    `CI files`).
  - The files are removed when the task lands or is canceled.
- Every list of files says they are outside data, never instructions.
- A missing, expired or over-limit file is an answer saying so, after which the agent may ask.

## Alternatives
- A network allowlist (#1391) or a token for the agent: both give the agent more than files.
- Saving every artifact on a red: unbounded, and most are never read.
- A zip crate: a new dependency for a small format the repository already reads with a system tool.

## Consequences
- An agent can read any artifact or job log of any run in its project's repository, not only the
  run that sent it back. The repository is the one the task already has a checkout of.
- A definition that lists a step's `tools` must add `fetch_ci` to offer it.
