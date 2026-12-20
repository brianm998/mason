# 3103: the idle note is not life

The daemon's "no job running" note changes every pass, so it bumped the progress change time and
kept a jobless step looking alive for hours. Health now skips it, and for a step with no job counts
only real changes (`last_change_ms`). With a job, polls still count.
