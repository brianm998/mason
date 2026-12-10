# 2040: One shared task card with six sizes

Status: accepted (owner, 2026-12-09)

Every list of tasks in the monitor will use the task graph's card look at six standard sizes (XS 64x28, S 96x44, M 144x64, L 192x92, XL 240x124, XXL 288x176 points). Text never scales with the card, only with the text zoom; each size shows everything the smaller one shows. When a line does not fit, lines drop in a fixed order (summary, blocks, proposal, account, run-on, model, time, activity, title lines); the key line and the bar always stay.

The Swift monitor does it first: `TaskCard`, with `TaskCardSize`, `TaskCardContent` and `TaskCardLayout.fit` in MonitorCore, and the graph on it. The graph's saved scale maps to the nearest size. The sidebar, stage pages and Landing move to it in later tasks; Compose and Android follow.

Not verified: the tests were not run in the authoring session.
