<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2548: Codex input excludes cached tokens

Status: accepted

`TokenReport.input` means input not served from the cache; cache reads live only in `cache_read`. Codex and Antigravity streams count cached tokens inside their input figure, so their adapters subtract it. The task budget formula stays as it is.

Existing `usage_runs` rows are not rewritten: Codex and Antigravity rows recorded before this change overstate fresh use by the cache reads.

Not verified: real Codex runs after the change; Opencode and Copilot streams were not examined for the same meaning.
