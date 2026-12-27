# 3976: the environmental wait does not count the runner queue

## Rule
A suite step ends as "the environment did not come back" after `env_wait` of time in which a run
was tried or backed off. Time a run waited for a GitHub runner, or for runner units, does not
count (#3847).

## Why
A queue means GitHub is busy, not down. Counting it ended healthy steps after 7200 s.

## Trade-off
A step can wait longer than `env_wait` in wall time. The retry backoff still counts, so a run that
never gets a runner still ends.
