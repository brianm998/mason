# 2855: the self-test sandbox measures nothing and reports what it waited on

Decision: the sandbox daemon gets a fixed CPU reading and no update checker; a timeout names the batch, phase, wait and newest note.

Why: nine hours of failed self-updates came from the sandbox landing being held by the real machine's heat and a rate-limited GitHub call, with an error that could not say so. `selftest.rs` is a gate file; the 300 s limit and all proofs are unchanged, so the gate is not weakened.
