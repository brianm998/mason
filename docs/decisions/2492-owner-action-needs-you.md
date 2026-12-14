# 2492: an owner-action task waiting on the owner is Needs you

Decision: such a task (queued, open items, not paused) is in `Ctx::needs_you`, not in
`needs_approval`, so every view that asks "wants the owner" agrees. Paused ones stay out (the
owner paused them), and finished ones leave when the last item is done, before the close grace.
The alert key `owner_action:<id>` dedups like `approval:`. The row's stage text stays "queued".
