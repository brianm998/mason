# 4052: a red batch with no proven culprit is divided, not sent back

Decision: when a batch's cause hunt ends at `on_red.cause_cap`, or because a gate refused the
fix-forward, nobody is sent back on suspicion. This replaces that part of decision 3594.

- The batch ends. Its suspects stay in the landing queue with their test results, divided into two
  halves that are each tested as a batch. Members that are not suspects land in the next batch.
- A half is tested on its own tree and lands only when green. A red half is not searched: its red
  is rerun (`rerun-failed`), then it divides again. N suspects need about log2(N) levels.
- A task goes back when it is red alone, with that run's evidence. A lone suspect of a larger
  batch is tested alone first.
- "The base is not red for the same tests" is the triage's run at the base (#3568). A lone task
  gets no further base run.
- Halves of one first batch run one at a time. Side by side, two changes that break the build only
  together could each pass on a tree without the other and both land.
- A test red in two halves is not read as the base's own (#3569): halves of one batch are related.
- The division is kept in the store's `meta` (`landing_division:<project>`), so it survives a
  restart. A task leaves its half at a verdict or when its queued head changes.

Not changed: a red the ladder runs to the end of without pinning still follows the earlier rule
(`llm_blame`, then every task back with an alert). So do the blames that need no search: a red own
test, the pre-check's prediction and a lint red in files one member alone touches.

The trade-off: halves running one at a time take longer than one search, and each level is a whole
batch run. It avoids developing, testing and queueing innocent tasks again.
