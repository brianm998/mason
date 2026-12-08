# 1919: the Compose monitor gets the Intake page as a section page

The page is `Page.Section("intake")` (`mason://section/intake`), as in the Swift monitor, so the
navigation, deep links and the phone's exhaustive `when`s need no new page type. Grouping, counts
and the per-verdict buttons live in `core` (`Intake.kt`) so they are unit tested without a window;
the page only draws them. Actions reuse the daemon's R1/R2/R4 endpoints with the same bodies as
Swift. `features.toml` marks compose `done`; android stays `todo` with its reason.
