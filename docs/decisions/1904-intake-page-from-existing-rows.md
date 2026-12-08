# 1904: The Intake page is built from rows the monitor already receives

Status: accepted (#1752).

The page needs the refine verdict for each imported issue. Rather than a new view that every client would have to subscribe to, the refine state rides on the sidebar's task row (`TaskRow.refine`, additive, only for imported proposals). Candidates and not-imported issues already arrive in the header. The page is therefore a pure function of the header and sidebar, follows the project filter for free, and is testable without a connection.

Consequences: the Compose monitor can build the same grouping from the same fields (R7). The attention total is unchanged (protected `attention.rs`); the Needs you count is shown on the page and tile. `clients/features.toml` gains an `intake` row and the `tracker-imports` description is amended; both are protected and wait for the owner.
