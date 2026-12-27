# 3887: an accepted submission outlives how its session ends

**Rule.** Once the contract has accepted a terminal submission, the step ends as accepted when
the session then times out, is stopped for silence, crashes, loses its host, or ends in a
usage limit, outage, lost login or spent credits. In the last four the account is still held.

**Exception.** A host refusal (the CLI could not run its commands) still outranks the
submission.

**Why.** The submission was checked and made durable before the agent was told it was
accepted, so nothing later in the session can make it less so.
