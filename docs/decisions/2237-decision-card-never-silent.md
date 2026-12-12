# 2237: a decision-card click is never silent

Decision: refusals, pending state and lost results are all shown on the card, in the client only.
A refusal goes to `actionErrors[task]` (also `lastResult` for batch keys); the card reads both.
A 30 s limit on `.sending` entries (injectable clock via `pulse(now:)`) frees the control after a
lost result. Alternative rejected: waiting for the daemon's `last_refusal`, which does not exist yet.
Not verified: behaviour against a live masond.
