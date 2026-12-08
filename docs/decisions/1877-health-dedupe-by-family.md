# 1877: health proposals dedupe by finding family

A finding key ends in an instance number, so exact-key dedupe never caught a second session for another task of the same judgement. The guard now compares the key without that trailing number; `differs` remains the way to file anyway, and its reason is written into the proposal body.
