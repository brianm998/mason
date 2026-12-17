# 2862: Compose draws the step strip from the Swift rules

The Compose strip model copies the Swift one (#2660) case for case: skipped steps are left out, a re-entered step is one chip with its latest round, the stuck step is `stuck_step` or else the current one, and the line order under the step is stuck reason, waiting, time in step, detail. With steps, the header leaves out the per-phase time because the strip carries the time in step; without steps nothing changes.

`clients/features.toml` changed only to mark compose "done" for `landing-step-strip` and drop the now-false `platform_reason` (owner pre-approved on 2026-12-13). No verdict, gate or ordering logic changed.
