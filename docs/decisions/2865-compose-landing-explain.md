<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2865: Compose landing explanation mirrors the Swift words

Decision: port `LandingExplain` word for word into `mason.monitor.LandingExplain` (pure, unit
tested) and draw it from `LandingExplainUi.kt`, wired into the existing batch page. Waiting reasons
and per-node jobs are left on today's display until the schema carries them. Only the compose value
of `landing-batch-explain` changed in `clients/features.toml`; `platform_reason` now names only Android.
