# 1503: the CI watch files one ticket per cause

Status: accepted (#1527).

## Context

On 2026-11-30 one Swift error on star's `develop` was filed as at least 12 tasks, because `signatures` read only exit-script and cargo failures: a compile error had no signature, so a red job was deduplicated only by its own name, and the same-pass merge also required the same workflow. Decisions 0544 (one ticket per red run) and 0691 (dedupe on job and failure) stand; this extends what counts as "the same failure".

## Decision

- `signatures` also reads compiler errors as `error: <repo-relative path>: <message>` (Swift/Clang/GCC `path:l:c: error:`, rustc `error[E..]` with its `-->`, Kotlin `e:`, MSVC/C# `error Cnnnn`), and failed tests of Gradle/JUnit (`Class > test()`) and XCTest (`Suite.test`). The checkout prefix, line, column and timestamp are dropped. Other toolchains give no signature and keep their excerpt.
- A job attaches to an open ticket only when that ticket names all of its signatures. When it names some, the job is filed for the rest and its body names the first ticket. In one pass the same holds across workflows: jobs whose signatures are all in a ticket being filed are named in it (`Also red`).
- A job attached to an open task is recorded on the task (a line in its body) and in the job's state (`ticket`, `covered`), so the long-red rule and the held-back view treat it as covered. A gate job keeps its freeze, names the ticket as the fix and raises it to urgent.
- A job still red on a newer run of a commit with the landing is filed again, as before. A canceled duplicate no longer matters: the job attaches to the surviving open ticket that names its signatures.
- A red whose error gave no signature is given a note naming the other open watch tasks (proposed ones too) that quote the same error line, on the new task and on each earlier one.

The freeze, gate, agreement and long-red thresholds are unchanged. Neither `crates/core/src/ci_watch.rs` nor `crates/daemon/src/ci_watch.rs` was checked against `PROTECTED`; `landing.rs` and `revert_blame.rs` read the signatures: `same_red` in `landing.rs` ignores compiler-error signatures, which it cannot compare with a run's failing test names.

## Alternatives rejected

- Attach on any shared signature (the old rule): a job with a second error would be hidden behind a ticket that does not name it.
- Hash the whole excerpt: line numbers and paths differ by system.
