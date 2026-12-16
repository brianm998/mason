# 2731: The batch page draws the recorded steps, and fixing is a step

Decision (owner, #2988): draw `BatchDetail.steps` on the existing batch page, add `fixing` as
its own landing step, and let a click anywhere on a batch card open the page.

The step list replaces the "Phases" section, which showed less (no start time, no round).
`fixing` is entered where the `fixing` phase is recorded and left when the attempt ends;
a failed attempt returns the batch to `finding_cause`, a fixed one starts a new round. It is
reporting only: no decision reads it.
