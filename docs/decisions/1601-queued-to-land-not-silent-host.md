# 1601: a task queued to land is not a silent host

Status: accepted.

Context: health reported `stuck:host` after 30 min for land-step tasks that waited in the landing queue; sessions then tried `release_holder` (refused) or asked the owner.

Decision: a new fact `queued_to_land` excludes the task from `stuck:host`, like `waiting` and `held`. It is true for a Landing task with no running batch, and for all Landing tasks while landing drains or the project is network-held. `stuck:host` stays for a task in a running batch.

Consequence: a hung batch is found by the landing findings (idle, ci-stuck), not by the host test.
