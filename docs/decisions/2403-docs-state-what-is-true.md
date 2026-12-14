# 2403: documents state what is true

Decision: `docs/DESIGN.md` is the only design document; the threat table names what enforces each
claim or says "not yet true"; a time budget that no check enforces is guidance, because a gate
on elapsed time would be a timing assertion. `docs_truth.rs` keeps the table from drifting.
