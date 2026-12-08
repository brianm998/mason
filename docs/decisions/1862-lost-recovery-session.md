# 1862: a lost recovery session is started again, once

A `session` row is written when the session starts, so it cannot mean "decided". It is final only
once the session ended (diagnosis row for the failure, or a later result row). A session that is
neither ended nor running here is lost: a `lost` row, then one new start; a second loss hands off.
`lost` is free text in `recoveries.decision`; no migration. Second-stage reads only `second`.
