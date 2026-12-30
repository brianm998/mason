# 4316: A landing step is stuck after twice its usual time

A step with a progress figure was stuck once quiet longer than its usual time (at
least ten minutes, or the run's stale limit). The usual time is a median, so half
of all normal runs passed it and alerted for nothing. The limit is now twice the
usual time. A step that really hangs is reported later; the limits that stop a
hung run are separate and unchanged. Steps without a figure already use three
times the usual time.
