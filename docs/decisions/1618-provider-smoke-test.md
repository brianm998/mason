# 1618: a real-account smoke test that records its stream

Status: accepted (task 1633).

Decision: the smoke test lives in `mason-adapters` (`smoke::run`) and takes an adapter, so the
command, the ignored cargo tests and the tests against the stand-in CLIs run the same code. The raw
stream is recorded by a tee in `launch_process`, switched on by an entry in `SessionSpec::env`, so no
adapter changes and no new trait method. Recordings are scrubbed by shape before they are written.

Why not read the events through the runner: it consumes them, and the fixtures need the raw lines
anyway; counting events by parsing the recording gives both.

Consequence: a hosted launch (step host) is not recorded; the command never uses one.
