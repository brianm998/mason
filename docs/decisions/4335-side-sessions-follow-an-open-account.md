# 4335: side sessions use another account when theirs is out

Amends decision 2027, which left the sessions beside a task's own steps on the preferred
adapter. The owner approved that they switch too. It covers conflict resolution and the
landing fix, trust review, blame, health (and its direct fix), challenger, refine, critic,
validation, the diagnoses, triage and release notes.

- The account used today (the project's, or the task's recorded one) stays while it is not
  held. Pacing alone does not move a session off it.
- When it is held, the proxy chooses under the project's rules: pin, accounts, agents,
  policy, routing and pacing (with the last-open-account rule). An account that waits for its
  check counts as held, so a side session is never the first to try it. There is no tier floor,
  and a side session queues for a session slot instead of skipping a full account.
- Adapter, tier mapping, session slot, limits and usage records follow the chosen account. A
  trust reviewer's `review_model` names the preferred adapter's model, so another adapter uses
  its own strong tier.
- A session the provider refuses holds its account and runs once more, from the start, on
  another account that accepts. A writing session's worktree is first put back as it was.
- With no account that accepts, each kind behaves as before.
- An owner chat keeps the account the owner chose.
