# 2988: the CI pause between looks follows the host's poll

Decision: `GitHost.pause` is the sleep between looks at pending CI; production 60 s, a Kit's
poll when one is installed. Why: the default `ci_pause` slept 60 s for real in tests.
