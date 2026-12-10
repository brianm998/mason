# 2012: shard and per-shard test counts for GitHub runs

Status: accepted (#2207)

A run out on GitHub shows no output, so its count sat at 0 until the end. We count from what GitHub gives while it runs: finished `run` jobs, and one log fetch per finished job fed to the suite's live counter. This is display only; the verdict stays the full parse of the finished output. Logs are not fetched under the low-water mark of the core quota (500), so the budget is protected first; the count then falls back to shards. A job whose log cannot be read is not asked again.
