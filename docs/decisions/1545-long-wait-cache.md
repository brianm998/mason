# 1545: a long check wait renews the cache or continues fresh

Decision: the develop session's `run_check` runs in a worker. Shortly before the provider's cache lifetime ends (reported by the stream's usage, minus 2 minutes) a call that is still waiting answers "STILL RUNNING"; the agent's slot is retaken for that short turn within 60 s, and the next call attaches to the same run. When the cache reads of keeping warm (a tenth of the context per remaining lifetime) exceed the writes of a fresh start (30k tokens), the turn is ended instead and the daemon continues in a new session whose prompt is the step's prompt plus a brief of what was changed, what was checked and the result.

Why: on 2026-11-30 21 waiting agents held 2.6M tokens of context past a 1-hour cache, to be written again on answer. A provider that reports no lifetime keeps the old behaviour, so nothing is assumed about a provider.
