# 2926: waits end when the outcome is decided

Decision: tests whose wait can become impossible use `Poll::Never` and a ceiling sized to the
passing case (300 s), instead of the 900 s floor. The landing wait uses `try_wait` (no floor)
because the batch's own failure is visible as a `SentBack` event. Consequence: a parked batch or a
brief-less hand-off fails with the reason at once.
