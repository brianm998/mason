# 1726: judge a landing against the freeze

Decision: the daemon gathers the landing task ids of each frozen project; `judge()` raises neither `stuck:task` nor `stuck:long` for them, and the one red finding lists them. Limits for landings not under a freeze are unchanged.
