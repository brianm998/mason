# 3185: the crash matrix stays in s170, not s14

The per-boundary `crash::at::` tests are not about the landing engine. s170 already
runs them ten times and s783 checks their count, so s14 skips them to finish well
inside its 900 s limit. The other crash.rs tests still run in s14.
