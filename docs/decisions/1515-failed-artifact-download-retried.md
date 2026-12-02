# 1515: a failed artifact download is retried, then ends the check

Decision: the run's completion is stored in the record (not inferred from `misses`), and download errors have their own counter (5 failures or 15 min), kept apart from `misses` (absent artifact, 3 strikes) so the two meanings do not mix.

Why not reuse `misses`: a 503 would then count towards "no result artifact", blaming the runner for a storage outage. Why a `.part` name: the blob store's error body was left as `artifact.zip`. No limit or gate is changed.
