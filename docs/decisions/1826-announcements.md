# 1826: announcements go to a chat webhook, once per tag

Decision: A train may post a card to a chat webhook when a build is `ready` and when a build
becomes public. The two posts have separate switches, both off by default. The webhook URL is a
reference in the machine-local registration (`[announce.<train>]`, `webhook = "env:NAME"` or
`"file:/path"`), never a literal and never in the repository; a literal is refused at load.

Why: a webhook URL is a credential. `ready` is the outcome that means the build reached its
private destinations, so a pushed tag or a failed build never posts. Posts are keyed by kind and
tag in `announced.json` (data directory), so a replayed event or a restart does not repeat one.

Failures: a post is tried up to three times on a timeout, 429 or 5xx; a refusal (other 4xx) is
recorded as done. The log line names the train and the reason, with the URL scrubbed.
