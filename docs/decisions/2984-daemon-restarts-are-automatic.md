# 2984: The daemon's own restarts are recorded as automatic

Every `RetryAsk` literal outside `http/` must set `auto` or `owner`, enforced by a source-walk
test, so an automated caller cannot default to being recorded as the owner. The sweeps and the
health session set `auto: true`.
