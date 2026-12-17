# 2857: page the owner when landing stays frozen

Owner decision (2026-12-15): a landing freeze at night reached nobody, because `notify.toml` set up
only `say` and a connected monitor keeps the daemon quiet. Page, but only after a delay, so the
fallback ladder (decision 2842) gets its chance first.

- New alert kind `landing_frozen`, key `landing-frozen:<project>`, raised by
  `attention::frozen_page_alerts` when a freeze is older than `[notify] frozen_page_after_min`
  (default 60; 0 pages as soon as the ladder is spent) **and** `fallback::ladder_spent` holds for
  its fix task: none exists, or it is canceled, waiting on a decision, handed off, or failed with
  all `fix_task_rounds` used. A fix task that is running, queued or about to land holds the page.
- Its text names the freeze, the fix task, the last failure line and what the ladder tried. It is
  an ordinary alert row, so it clears when the freeze lifts.
- Default route: monitor, sound, speech, push and APNs, all at once, with the one reminder
  (30 min). Its notices ignore quiet hours (`IGNORES_QUIET`).
- With no phone channel set up (no ntfy, and no APNs with a registered device) and `[speech]
  daemon = true` with a command, the daemon speaks the page itself, connected monitor or not, and
  the monitors are not also queued to speak it.

What the owner must add for the page to reach the phone: an `[apns]` table in `notify.toml`
(`key_file` of the `.p8`, mode 0600; `key_id`; `team_id`; `topic` = the app's bundle id), and a
phone that has registered a push token with the daemon. Or `[ntfy]` (`topic`, optionally `server`
and `token`) for push. Not done on the owner's Mac; APNs is not configured there today.

Not verified: a real delivery to Apple's service (tests use the loopback fake) and the real `say`.
Trust: no PROTECTED path is touched.
