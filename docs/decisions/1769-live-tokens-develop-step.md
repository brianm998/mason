# 1769: The live-tokens test reads the develop step

Status: accepted (task 1999).

The test waits for the develop step's record, not the first record with tokens, because the explore session reports the same figures. The stream-event check uses `pending_log` (counted lines), as the sibling test does. The exact (4, 50) figures and all wait bounds are unchanged.
