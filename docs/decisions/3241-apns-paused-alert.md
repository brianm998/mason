# 3241 — Identify the APNs test alert by its pause key

The store orders active alerts by start time and then key. An earlier alert
or one that sorts first on a tie can occupy index zero even when only the
pause is routed to APNs. Looking up that row's deliveries can fail after
the expected push has already arrived.

Use the global pause key `paused::all` and the live row's `since` to check
the occurrence that triggered the push. A missing pause, wrong kind or
missing successful delivery fails the test. Prepending a synthetic row to
the snapshot exercises the ordering case without depending on daemon load
or timing. Production routing, provider caching and quarantine are unchanged.
We could not confirm the original failures from historical logs.
