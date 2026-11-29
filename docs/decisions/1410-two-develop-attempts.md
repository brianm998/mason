# 1410: two develop attempts after a repeated red

Context: 23 tasks failed in the 14 days to 2026-11-28 with a suite still red at the round limit; after the fresh-eyes note (#1288) one session still has to find the fix.

Decision: an option, `develop_attempts`, off by default. When the send-back that caused a develop round repeats a signature, the round runs two sessions in separate worktrees and keeps the first whose tests pass.

- The trigger is the repeat only. Four different send-backs get the note, not a second session.
- Only send-backs count. The feedback history also holds the runner time of a round's checks and an approving review's advice; `roundbudget::parse` now leaves both out. Before, two develop rounds that ran a check counted as a repeated reason, which, where such an entry was the latest, could have started two attempts with nothing red twice (and gave this task its own fresh-eyes note, "2x develop: runner time of this round s checks"). The fresh-eyes note of #1288 now fires later in those cases. No limit changes.
- A continues the task's branch; B starts from the base, so the two samples are independent.
- Each attempt is tested with the code path of `run_check`, not a plain shell command: slots, GitHub placement and suites apply, and no limit is bypassed.
- The choice is by tests (first green). The vote over normalized patches and the smallest diff only break ties, which two attempts rarely produce. With no green attempt, A's submission goes on (B's if only B submitted) and the test step judges it. No verdict, gate or budget changes.
- The second session is opportunistic: it never makes the first one wait, and waits for a session slot only while the first session runs.
- Not chosen: stopping the loser early (cancelling a live session safely is more machinery than the option is worth before it has shown it saves rounds); more than two attempts.

Cost: up to twice the tokens and test runs of a round. `attempts.json` records both so the rounds saved can be weighed against the tokens before the option is turned on more widely.
