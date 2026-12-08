# 1847: automatic private builds

Decision: a train builds by itself only when its project's `kind = "release"` schedule says so, by the same start path as the owner's, as a private build with the trigger `nightly` or `drained`.

Choices:
- **Off by default, never public.** No entry, no automatic build. The start is `commands::start`, so every gate applies; nothing publishes.
- **Trigger is not an HTTP field.** `StartReq.trigger` is set only in `release_schedule.rs`.
- **Nightly.** Due by the CI schedule's rule (once per local night, stamped in the row), skipped when the daemon only comes back more than 6 h after its time. The night is used by a start the runner then refuses.
- **Drain.** Drained means no task of the project is queued, exploring, developing, testing, in review or landing; tasks waiting on a person do not count. The project is the scope because tasks carry no train. It must stay drained 10 min (`settle`) and 6 h must have passed since the newest build (`min_gap`); the 10-minute quiet timer is in memory, so a restart only delays.
- **Nothing new, no build.** `landed_since` the build the next one carries on from is 0.
- **Failed builds are held.** A newest build that failed (before or after upload, or unconfirmed) and whose draft was not cleared blocks both triggers until `landed_since` is above 0. The hold is read from the records. Clear failed (#1698) marks it discarded, which lifts the hold and makes its changes new again; a cancelled build is not a reference either.
- **Outlook.** One sentence per train, in this order: build N is running; last build failed at HH:MM; nothing new since build N; waiting: held by #T; next build in about N min; next nightly build at HH:MM.

Not verified: see `docs/stages/s2072.md`.
