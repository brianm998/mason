# Decision 2056: a landing batch of client-only tasks skips the cargo suite

A batch's cargo-mapped union of only new stage, decision and exit files adds no smoke set (as #2158 did for the test step). If then no test target reads them, the cargo suite is not run at landing, with a note saying the nightly full test runs it. Anything else (a crate path, an edit to an existing doc or script, `extra` red tests) narrows as before. Why: such a batch cannot change what the 1,500 smoke tests prove; the nightly full test stays the backstop.
