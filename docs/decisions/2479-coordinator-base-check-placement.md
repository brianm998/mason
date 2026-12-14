# 2479: Place a base check before acquiring a local slot

Status: accepted (task 2745).

A coordinator-only daemon can have a local test-suite limit of zero. Base checks bypass local slot acquisition and local run registration on that daemon. This applies to both the command path and the shared runner used by last-round checks.

Keep a base check on the node that produced the red when that node is known. Check node notes under the step, the empty scope, and the suites for the same run before falling back to the step's GitHub record. With no known red node, a coordinator takes a node with room, then GitHub if available, then waits for a node. A node wait appears as such in task activity and is bounded by the existing node-executor limits.

Placement on machines that run tests locally retains the existing mode and heat rules. The evidence required to excuse a failure is unchanged.
