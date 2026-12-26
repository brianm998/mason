# 3632: A red batch is judged again when the known-red ledger is written

While a batch looks for the cause of a red (`finding the cause` or `fixing`), a write to the known-red ledger judges its red again. The rule is the triage's: a quarantine excuses by name, a base-red entry only a failure that reads as the one it records, and nothing excuses a test a member was filed to fix.

- **Nothing left:** the split or repair session stops and the batch lands on its verified tree (a moved base follows the usual rebuild rule). The alert and freeze of a base red stay, and the batch does not count against the batch size. Where a red suite stopped at its first failing binary, or part of the batch already landed, the rest is assembled and verified again instead.
- **Something left:** the hunt goes on with that alone. A split under way is started again, since its earlier verdicts were about the excused test.
- **Never excused:** a red suite that names no test, a build-floor or CI red, a timeout.
- **Fix-forward** is not started when the ledger holds every red test, whatever error it failed with. Held tests are not given to the repair otherwise.

**Trade-off.** The batch notices at its own checkpoints (between rungs and runs, and in the repair session's stop check), not the moment of the write. A run already going finishes first.
