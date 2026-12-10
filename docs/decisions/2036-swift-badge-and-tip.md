# 2036: the Swift monitor draws the badge and a live tip, and decides nothing

Context: the daemon sends one health badge per task (#2025); a develop bar only moves once per plan step.

Decision: the badge's kind and level map to icon and colour in `TaskBadgeStyle`; unknown levels are gray, so held is never drawn as a warning. The bar adds hairline ticks per todo item, fills the current item by a check's real count, and a tip at the fill edge that flashes on `updated_at_ms` and fades over `stale_after_ms` (a still tip with Reduce Motion). A percentage is never estimated. The tip is hidden from VoiceOver; only the badge text joins the card label.

Consequence: the Compose client copies these choices. Only status values in `clients/features.toml` changed.
