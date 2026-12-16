# 2669: run_check reuses a delivered result for an unchanged tree and command

Decision: an agent's `run_check` repeated on the same tree and command is answered from the
recorded result (red too) and says so; `fresh: true` runs it again. Gates, the test step and
landing never reuse. Reason: 14.1+4.6 weighted runner-hours of identical repeats in the audit
window (Testing audit 2026-12-14, R5). Cost: a flaky failure is shown again until `fresh`.
