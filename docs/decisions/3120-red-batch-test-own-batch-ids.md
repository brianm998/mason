# 3120: the red-batch progress test isolates its batch ids

Decision: the test takes batch ids of its own with `own_batch_ids`, as its green sibling does.

Why: batch progress is process-wide, keyed by batch id, and ids restart at 1 per store, so ids
collided with other tests' batches. Why no exit script: a cargo test proves it.
