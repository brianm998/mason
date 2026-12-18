# 2962: Mark a queued task landed when its head is already on the base

Status: accepted

Decision: each landing pass looks at the tasks queued but not in a batch; one whose recorded head is an ancestor of the fetched base tip is marked landed with no batch, whether or not landing is paused. Members of a forming or running batch are left to that batch. Open debts are not touched. `mason landing` shows "N marked landed: already on the base".
Why: after a hand merge onto develop the tasks were noticed only inside batch assembly, after the window, and a batch could run lint and build over code already on the base.
Not verified: behaviour against a real GitHub remote; the base is fetched at most every 5 s per project by this look.
