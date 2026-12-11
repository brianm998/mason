# 2129: slowdown eval cases are scored on separate questions

`mason prompts eval` (#1139) replays read-only steps under two prompts and has a grader compare
them. It gets a fourth step, `slowdown`, for the slowdown investigation (#2270).

- A case holds `facts.json` (the saved facts bundle), the incident window and the expected answer
  as fields: start, size, work, cause, confidence. The replay is a fresh session with the playbook
  and those facts only: no task, no memory, no decision record or ticket written afterwards. Its
  worktree is at the commit MASON ran then (`head`).
- The grader reads each answer and reports the start and size it gave, whether it names the work,
  whether its top-ranked cause is the recorded one, and the confidence it states. The code then
  scores: start within an hour, size within 25%, confidence no higher than the case allows. Work
  and cause are the grader's call. Each is its own score, so a right start with the wrong cause
  fails on `cause` and nothing else.
- Honest confidence means no more than the facts support (`expect_confidence` is that maximum);
  an answer that states none is not honest, because the playbook asks for one.
- Leak check: a date after `window_end` in the facts makes a case unloadable, and one in a
  replayed answer is flagged and fails that side on `no-leak`.
- Results stay information only (decision 1236): nothing reads them as a gate.

Dates are the only thing the leak check looks at. A ticket number or a later commit hash quoted in
an answer is not detected.
