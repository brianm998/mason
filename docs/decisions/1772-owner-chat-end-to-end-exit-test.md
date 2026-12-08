# 1772: The owner chat and owner steps have one exit test across providers

Status: accepted (stage 1782).

Decision: `scripts/exit/s1782.sh` runs the whole owner path against a real masond twice, with the
task's agent on a Claude-shaped account and the steps chat switched to a Codex-shaped one, then the
other way round: a develop step asks a card whose recommended option has two steps on a registered
node; `monitor-tool instructions` opens the dialog's model, ticks a step, writes in the steps chat,
sees the partial text (where the adapter streams it) and a `revise_steps` revision with the tick
carried over; it stops the running turn and sends again, switches the account and sends, and sends
Done with `steps_run`. The script checks the second agent's prompt holds the transcript and the
revised steps, and the resume note names the revised version and each step's state. Compose has no
daemon driver, so the script records the steps chat's `GET /sessions/{id}` and the Compose core
test `RecordedFlowTest` reads it with the client's own parser.

Also: `fake-codex`'s `sh` action gets the prompt in `$FAKE_PROMPT`, as `fake-claude`'s has.
