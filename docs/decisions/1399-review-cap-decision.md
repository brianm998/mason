# 1399: the review round cap ends in a decision

Decision: at a review step's last round, severity decides. No blocking finding left: go on, file the findings as proposals. A blocking one: the owner chooses land, one more round, or cancel. The task does not fail.

- The cap is the same number as before (`max_rounds` after the layers, counted by `Ctx::round`). No limit changed.
- A step with no `on_red` is unchanged: it had no rounds to run out of.
- "Findings are all minor" can only happen when validation confirms no blocking finding: the contract refuses a `changes` verdict without one.
- Two new events, not a wider `QuestionAsked`: that event stays illegal from review, so a reviewer session gains nothing.
- The card is routed by the hash on record, not by its key alone, so an agent's question with the key `review-cap` is an ordinary question. Triage is refused for the key outright.
- "One more round" keeps the round count. If that round still has a blocking finding the card comes back. So does a retry from the card, which supersedes no run.
- Free words on the card are one more round: the choice that skips nothing.
- Addressed: landed or let go on means the diff the finding was raised on is the final one, so false. After one more round, the later review's `fixed` or `not_fixed` answer; withdrawn or unanswered (minor findings are never required to be) is unknown. Waiting and canceled are unknown. The rate is addressed / (addressed + not addressed).
- Only capped rounds are recorded, so the rate says nothing about reviews that stayed under the cap.

Needs the owner's approval: verdict logic at the cap (`jobs.rs`, `reviewcap.rs`: a task can now pass review with minor findings, or land over a blocking one on the owner's word), `attention.rs` (protected: who may answer), the exit script and weight under `scripts/exit/`, and two new event kinds in the log.
