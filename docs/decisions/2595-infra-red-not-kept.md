# 2595: An infra-only CI red is not kept

Decision 0962 keeps a red for reuse until the owner retries. An infra-only CI red (every failed
job never got a runner, was cancelled, timed out or lost its runner) proved nothing about the
change, so it is outside 0962: `keep_run` does not store it, `cached_run` refuses rows an older
daemon stored with an infra mark, and a reopened batch (`recorded_ci`, #2616) does not carry on
from an infra-only run. Real reds are kept as before.

Not verified: the three-round count was not changed separately; an infra-only batch is held, and
since its red is no longer kept, the next round runs CI again. Rows from older daemons carry no
flag, so they are recognised by their notes only when those say "infra only".
