# 3034: a batch waiting for the batch ahead is never stuck

Decision: a batch whose current step is `waiting_ahead` is not judged stuck; its time belongs to the batch ahead, which has its own rule. A stacked batch that conflicts with the tree ahead enters that step before it waits.
