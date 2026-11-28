# 1352: test steps run what changed since the last green test step

Status: accepted (owner approved in the 2026-11-27 pipeline-health review).

## Context
After a send-back the test step ran the branch's whole selection, even for a one-file round. Earlier greens counted only on the exact tree or the same dep-info key, which a base fold or any edit breaks.

## Decision
Remember per task the tree of the last green test step and the tests that failed since. The next test step selects by the diff from that tree (base commits merged in included), plus the failed tests; the rest is carried and reported as such. No record, or a path the impact map does not name, runs as today. The landing batch is unchanged.

## Consequences
- A test-step green rests on earlier greens for the parts the change did not reach. A dependency the map cannot see is not re-run until the landing batch runs the whole selection.
- The first test step is unchanged. The records are per task, in the store.
- Not verified: behaviour on a live daemon across two test steps.
