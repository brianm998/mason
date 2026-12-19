# 3087: a session with no commit is `no fix`

A session that ends with HEAD unchanged found nothing to repair. Calling that a gate refusal
misled the owner. It is recorded as `no fix` with the session summary, and is still a failed
attempt (counted against `fix_failures`). No gate is loosened.
