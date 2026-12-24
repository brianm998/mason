# 3595: where a landing batch's suites and reruns run

Task #3876. Builds on #3169 (a batch's home node) and #3155 (a step's home).

- A batch's suite run goes to the batch's home node when that node can run the suite. The
  suite's own rules still decide: `remote = false`, a device, `exclusive`, `github_only`, its OS,
  its needs and a refusal by the node. A suite the home cannot run is placed as before and the
  home is kept.
- A rerun of failed tests goes first to the host of the latest run that showed the red (stored
  per batch and suite), so the tree and `target` are there, and a pass is on the same system.
- A host is left only for the reasons a batch leaves its home. A full node is waited for up to
  `[nodes] home_wait`; the run then is placed as any other, and the reason is kept.
- "The same system" is the same host (a node's name, GitHub, this Mac) and the same operating
  system. Two GitHub runners of one OS count as the same.
- Runs of the base are not bound: they would replace the batch's tree in its slot's `target`.
- A pass on another system is counted in `mason report` but judged as before.
