# 1599: Landing detail pages in Swift use the typed commands and a pure rules file

**Context.** The Landing cards (#1569) linked to stub pages; the daemon now has `batch_detail`,
`batch_history` and `list_debts`, `pay_debt`, `waive_debt` commands (#1568).

**Decision.** Use those typed commands, with answers decoded from proto3 JSON by SwiftProtobuf
(`ignoreUnknownFields`). All layout and text rules (paging, split tree, debt rows, actions) are
in `MonitorCore/LandingPages.swift`, tested without views. Paging state is one struct on the
model. The batch page polls every 3 s while live; debts every 5 s. Waive shows only when the
model is the owner and can act (`canAct`); the daemon still enforces owner-only.

**Rejected.** A new push stream for batch detail: more daemon work for little gain.

**Not verified.** Not compiled or rendered here. **Trust.** None.
