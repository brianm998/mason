# 2612 — Scope search work to sidebar data and audio preparation to the sink

A sidebar assignment discards the search index. Release updates also advance
the layout revision, but leave row text unchanged. Build the index lazily so
idle monitors skip lowercasing. Keep fields separate to preserve substring
semantics and keep only the last query's results, keyed by the same state
that identifies each sidebar header. Once requested, lowercase bodies stay
until the next sidebar assignment to avoid rebuilding on checkbox changes.

The session owns one sink. Start voice enumeration once in a detached task
and publish names on the main actor. A pending or unknown voice uses the
system default. The picker must not cache a pending empty list. Cache sound
load tasks by name so concurrent requests share the lookup and cancellation
of one playback leaves the load available. Playback and completions stay
on the main actor.

The tests cover work counts and injected voice selection. Actual XPC latency,
audio hardware and the cause of the reported freezes remain unverified.
