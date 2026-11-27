# 1243: every open alert shows in the monitors

Decision: place each open alert by its key (and kind) in exactly one place, and give the alerts
that have none a banner built from the live alert row. Why: the tracker alert was spoken six times
on 2026-11-27 with nothing to open, because `header` never read the alert table.

## Where each alert shows (`mason_core::notify::place_of`)

- Attention list (the task's own entry): `needs_you` (question, proposed, approval, circling,
  red-fix, diagnosis), `failed`, `blocked` (held-blocker), the task `environment:` alerts.
- An existing banner, no second one: `paused`, `definition`, push-auth (`landing` kind,
  `push-auth:` key), the landing freeze (`frozen:`), `credentials` and every `provider_*` kind
  (the holds banners).
- A new banner from the open alert (`Place::Header`): `tracker` (stopped: `action`; not
  answering, pending, deps: `warning`), `daemon_bug`, `daemon_down`, `stalled`, `runtime`, `disk`,
  `host_lost`, `git_stuck`, `numbers`, `review`, `debt`, `known_red`, `never_fits`, `long_wait`,
  `node`, the project `landing` alerts, `cpu-reading`. A kind with no entry also lands here, so a
  new kind is never invisible; a test fails until it is declared.

The banner's text is the alert's text (cut to one line, the whole text in `detail`), and it is
gone when the alert row clears, acknowledged or not (an acknowledged alert is still open, so it
stays). `notify::prune` already drops an announcement for a cleared or acknowledged alert, so a
cleared alert makes no further sound.

`Banner.target` says where "open it to look" leads: `mason://landing` for a project's alert (it
holds the tracker line), `mason://health` for the rest. Swift and Compose show an Open button.

A reload that changes `[tracker]` calls `Hub::refresh`, so a stopped poll tries at once.

No gate, guard, budget or trust file changed; `attention.rs` is untouched.
