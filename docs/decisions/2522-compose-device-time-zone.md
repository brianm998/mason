# 2522: Compose clients format instants in the device zone

The Compose clients format epoch fields themselves in `ZoneId.systemDefault()` instead of showing
the daemon's UTC clock text, because a phone may be in another zone than the Mac running the daemon.
"UTC" is shown only when the zone's offset at that instant is zero. `resets_text` stays as a
fallback when `resets_at` is 0. Zone and "now" are injected for tests.
