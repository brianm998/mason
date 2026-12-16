# 2716: Compose in-flight cap in Settings

Decision: mirror the Swift section as it is, reading the daemon's `in_flight` object and writing
`{"set":{"max_in_flight":n}}`. The task-page link goes to the Settings page (not to the section), as in Swift.
Turning "No cap" off picks the current in-flight count (or 20) as the first cap, as Swift does.
`clients/features.toml` (protected) changes one row: compose "done"; `platform_reason` stays because android is "todo".
