# 3510: a red base's recommended rerun or code fix is applied without asking

Status: accepted (owner, 2026-12-22, task 3815). Amends decision 3133. Amended by
[decision 4195](4195-repair-goes-through-review.md): under `holds = "review"` a protected or looser
plan is filed too, and a dismissal is applied once proved.

Red-base cards waited for a click that nobody knew to make: of 33 project diagnoses in two days,
none was applied. So for a `base:` problem, or a `freeze:` one a red base caused, the recommended
option is applied by itself when every action in it is `rerun_ci`, `fix`, `file_task` for the same
project, or `wait_for` an open task of that project.

It stays a card when it holds anything else, when the owner acts on it, when a challenge refuted
it, when a plan names a protected path (the compiled list and the project's own), or when a plan
reads as removing or loosening a test, a limit or a gate. That last check reads words, so it errs
towards the owner; the gates after develop are unchanged and are what actually holds.

Automatic fixes take the `tasks` route at priority urgent, filed as `OwnerAgent` (the text comes
from a session that read CI logs). The red-fix marker, which pauses the project's other tasks, is
added only when the gate is red: a landing or CI freeze, or a red gate job.

One fix at a time: while a task an earlier diagnosis of the project's red base filed or waits for
is open, no diagnosis of that base starts and nothing is applied. A rerun is done once per
problem, on the run the problem names, and not at all when that run was rerun or replaced.

`[diagnose] apply_base_fixes = false` in `daemon.toml` turns it off without a new build. A file or
value that cannot be read also turns it off.
