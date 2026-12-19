# 3033: a superseded commit is not red on the card

Status: accepted. A commit whose CI runs were all cancelled by a newer push shows the last
finished reading with the superseded sha named. Only the card reads this; `judge_runs` still
counts `cancelled` as red for releases. A cancelled job with the timeout annotation stays red.
