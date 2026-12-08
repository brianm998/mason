# 1839: The landing view says when a masond update drain holds the queues

Status: accepted (task #2048, stage s2064)

While a masond update waits to take over, nothing on the Landing page said so. The view now
carries the drain: `LandingView.drain` (page line: target runtime, when it began, what it waits
for by batch id/phase and check, and when it takes over regardless, from `takeover_wait_s`),
`ProjectLanding.drain_hold` ("not forming: held for the masond update (since HH:MM)", shown
whatever else holds the project, a freeze included) and a ` · held: update` suffix on each
queued task's reason. `mason landing` prints the page line, and says "not forming" for a held
project instead of "forming now: nothing else is moving".

The text is written from `draining()`, `batches_survive()` and the drain's wait list, so with
batches surviving the drain it says they go on forming and only a project the drain really holds
(`holds_batch_work`) gets the card hold and task suffix. Both monitors show the fields.

Not verified: the Swift and Compose builds and tests were not run here, nor the Kotlin
(Wire) generation; the Swift protobuf was regenerated with protoc.
