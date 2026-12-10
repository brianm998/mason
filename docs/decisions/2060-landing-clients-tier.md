# 2060: landing builds the monitor clients in a `clients` tier

Status: accepted (task 2234). Gate change; the owner approves.

- The landing runs the suites of a tier named `clients` over the batch's union, as well as the `batch` tier's suites. Both are picked by one impact-map selection. MASON's tier names `swift-clients` and `compose-clients`. Reason: resolver-merged and jointly merged client code broke develop twice on 2026-12-09, and no landing compiled it.
- A clients suite runs only when the union selects it. A suite it leaves out is named in the batch's note ("NAME: not selected for this batch"). Reason: a cargo-only batch pays nothing, and the note shows that nothing was proven for the clients.
- Clients suites always run whole: `narrow` stays a batch-tier key. Reason: each takes about a minute.
- A red follows the same `[on_red]` ladder. Nothing that passed before is excused: this only adds proof.
- Other tier names keep their current meaning. Only `batch`, `clients` and `lint` run before the push, and `post-land` runs after it.
