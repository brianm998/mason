# 2100: Compose owner-action page mirrors the Swift one

Decision: the Compose monitor gets the owner-action task page with the same logic, names and texts as the Swift `OwnerAction` (s2318), kept in `clients/compose/core` so it is unit-testable without a UI. The view is thin; the generic controls that do not apply to such a task (CPU, placement, step squares, Steps, Skip all testing) are hidden by `OwnerAction.controls`.

Why: one design on both clients and one `[feature.owner-action-checklist]` entry; the daemon already sends the data and the tick/help endpoints.

Trust: `clients/features.toml` is protected; the only edit is `compose = "done"` (and dropping the "Compose follows" reason) in the existing table.
