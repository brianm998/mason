# 4056: an option of an agent's card may wait for tasks

A develop agent asked the owner to hold its task until another landed; MASON could not tell the
option meant a wait and restarted the agent at once (task 4302).

- The wait is declared by the agent (`wait_for` on the option), not read from the label. A label
  that says "until #N lands" without it is refused, so the two cannot drift apart silently.
- Only the owner's answer starts it: triage and the clock get 403, and the clock does not take a
  recommended option that has `wait_for`.
- The task stays in `needs_attention` (it takes no in-flight slot) rather than gaining a state or
  blockers, and reuses the deferred answer of #2518.
