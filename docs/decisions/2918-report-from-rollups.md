# 2918: report and digest are served from kept rollups

Decision: the two routes return the last answer made and refresh it on a dedicated thread,
instead of computing on the 4-thread request pool inside the CLI's deadline.
Why: a 7-day report replays the whole log and starved the pool; the CLI gave up.
Cost: an answer may be up to a minute old (or as old as the last request while idle); the first
request after a start sees `computing`. A persisted rollup table was not added: it needs a
store migration and the cache is enough to stay within the deadline.
