# 2107: the daemon sends each window's zone

Decision: `UsageWindow.zone` is computed in the daemon by the rule the card level uses, and clients only map it to a colour.

Why: a window's own `state` can be "ok" while the card is low (`warn_at`), so clients cannot rebuild the zone from window fields; one shared function keeps card and line in agreement.

Rejected: sending `warn_at` and letting each client decide (three copies of the rule).
