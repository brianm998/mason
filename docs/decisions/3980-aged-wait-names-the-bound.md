# 3980: the aged-wait note names the bound a wait has passed

Status: accepted (s4229). Amends the evidence rule of 1620.

Context: under 1620 a fresh holder grant makes any long wait a `stuck:aged-wait` note, with the whole-queue bound as evidence only. A wait far past that bound (#4056: 894 min against 553 min) read the same as one under it.

Decision: when an aged wait is past the position bound or the whole-queue bound (both as in 0605, with the `wait_m` floor), the summary names the bound, whatever the holders do, and the evidence gives position, queue depth, longest holder run and newest grant. A full-CI check holder still gives no bound.

Unchanged: the finding stays a Note with the same key, it never starts a session, and only a quiet queue raises `stuck:wait`.
