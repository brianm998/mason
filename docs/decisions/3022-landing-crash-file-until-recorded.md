# 3022: landing_crash files its tasks until one is recorded

Decision: the landing crash test repeats `task add` until it is recorded or the daemon is gone,
as decision 0165 did for crash.rs, instead of filing once and ignoring the answer.

Why: a request a loaded machine failed before the daemon recorded anything left the injected crash
unreached. Only the way the test waits changes, never what it asserts.

Note: the regression set asks for tests under 10 s; this one takes minutes and is listed because
the ticket asked for it.
