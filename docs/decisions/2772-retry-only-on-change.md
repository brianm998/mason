# 2772: auto-retry only when something changed; base red is typed

Decision: landing failures about a red base or a tampered checkout are `FailCause::BaseRed` / `Tampered` (class code), never retried on a timer. A base-red task is retried once its project's freeze lifts. Every automatic retry is compared with the previous attempt's task head, base tip and failure signature; all three equal means no retry and a hand-over to recovery.

- Owner decision 2026-12-15 (pipeline policy; `landing.rs` is protected).
- A refused retry ends the automatic retries and goes to recovery.
- Not verified: behaviour on the live pipeline.
