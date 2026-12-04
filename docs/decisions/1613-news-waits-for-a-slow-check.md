# 1613: news of a failure waits for a slow check

Decision: `wait_news` asks the watch for news only after the check has run 30 s.

Why 30 s: long checks (minutes) keep the early news #1610 was for; checks that end within
seconds answer their verdict. The value is a product threshold the owner may change.

Alternatives:
- A grace period after the news appears: still timing-dependent on a loaded machine.
- Removing failure lines from the fixture: not deterministic, the watch reads every output line.
