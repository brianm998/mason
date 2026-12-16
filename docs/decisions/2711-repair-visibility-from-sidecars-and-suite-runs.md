# 2711: repair visibility is built from sidecar files and the suite runs, not from landing.rs

Status: accepted.

The live progress, the repair result and the rungs could be recorded by the ladder in `landing.rs`, which is protected and would need the owner's approval. The session code (`conflictagent`, `fixagent`) already sees the events and is called by the ladder at the right moments, and every run already leaves a `BatchSuiteRun` named by its id. So progress is a small file replaced on each event, the result is written by `fixagent::record`, and the rungs are read from the run ids. Nothing in a gate, budget or verdict changes. The cost: rungs that ran no suite (a refused repair) appear only through the result row, and bisect members are matched by order.
