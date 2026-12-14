# 2535: the re-check after a split accepts the batch's own early landings

Decision: a moved base no longer voids the split re-check (#2262) when every commit on it since the red round is an early landing of this batch. Any other movement keeps the whole pick. Safe because the red round ran the whole pick over a union containing the remaining and the early-landed tasks; the delta is the diff to the new union.
