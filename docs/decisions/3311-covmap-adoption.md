# 3311. Collect finished coverage runs before asking for runners

A released map can still have useful artifacts after its ref disappears. On adoption,
use the recorded completion or release, or ask GitHub about the known run. Download
only the recorded shards and accept only maps for the adopted commit. Save any usable
subset before marking the record collected. The normal sharded executor may start
replacement jobs, so this path never enters it. A running adoption keeps its original
commit while it queues. Fresh work still follows the base.

Allow six hours from observed completion and three failed collection passes. Six
hours gives the hourly job several opportunities without losing a day of refreshes.
Three failed reads allow two retries across daemon restarts. If every artifact is
missing or expired, give up immediately. A legacy released record uses its last
modification time as the best available estimate of release.

Persist `cancelled_by=stale` and log the GitHub run ID and reason once. A refresh
marker requests a replacement at the current base even if the old run left a backoff
or an outstanding start. The replacement still needs runner capacity. A stale record
cannot be reused even if the base still names the same commit.
