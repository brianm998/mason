# 2940: a departed member stops its batch's runs and the batch re-forms

Decision: a member's run ending as Canceled, Superseded or Failed is a stop condition like
the owner's abandon, but the batch is not abandoned: it drops the member and verifies the rest
again on the same base. A verdict of the batch itself (landed, sent back) is not a departure.

Why: #3160's cancel left batch #1824 verifying for 25 minutes and the batch stacked behind it
verified again for nothing. `crates/daemon/src/landing.rs` is protected; the owner approved the
change on 2026-12-17.

Not decided here: keeping a stacked batch running across the re-formation of the batch ahead.
Its tree holds the departed change, so it is rebuilt.
