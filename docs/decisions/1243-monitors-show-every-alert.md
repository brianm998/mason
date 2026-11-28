# 1243: every open alert shows in the monitors

Decision: place each open alert by its key (and kind) in exactly one place, and give the alerts
that have none a banner built from the live alert row. Why: the tracker alert was spoken six times
on 2026-11-27 with nothing to open, because `header` never read the alert table.

## Where each alert shows (`mason_core::notify::place_of`)

- The task's own entry (`Place::Attention`): `needs_you` (question, approval and circling in
  Needs you; proposed in Proposed; red-fix and diagnosis cards on the task page), `failed` (the
  Failed section), `blocked` (held-blocker) and the task `environment:` alerts (the task row's
  wait line and its page).
- A new banner although its kind is `needs_you`: `agent-bin:<project>` (an agent CLI that
  cannot start, landed on the base meanwhile). It names no task, so no attention entry holds it;
  the banner is `action` level and its text names the registration file.
- An existing banner, no second one: `paused`, `definition`, push-auth (`landing` kind,
  `push-auth:` key), the landing freeze (`frozen:`), `credentials` and every `provider_*` kind
  (the holds banners).
- A new banner from the open alert (`Place::Header`): `tracker` (stopped: `action`; not
  answering, pending, deps: `warning`), `daemon_bug`, `daemon_down`, `stalled`, `runtime`, `disk`,
  `host_lost`, `git_stuck`, `numbers`, `review`, `debt`, `known_red`, `never_fits`, `long_wait`,
  `node`, `recovery_handoff` (`action` level, opens `mason://task/<id>`; no monitor view showed
  the hand-off's brief line), the project `landing` alerts, `cpu-reading`. A kind with no entry also lands here, so a
  new kind is never invisible; a test fails until it is declared.

The banner's text is the alert's text (cut to one line, the whole text in `detail`), and it is
gone when the alert row clears, acknowledged or not (an acknowledged alert is still open, so it
stays). `notify::prune` already drops an announcement for a cleared or acknowledged alert, so a
cleared alert makes no further sound.

`Banner.target` says where "open it to look" leads: `mason://landing` for a project's alert (it
holds the tracker line), `mason://task/<id>` for a recovery hand-off, `mason://health` for
the rest. Swift and Compose show an Open button.

A reload that changes `[tracker]` calls `Hub::refresh`, so a stopped poll tries at once.

No gate, guard, budget or trust file changed; `attention.rs` is untouched.
