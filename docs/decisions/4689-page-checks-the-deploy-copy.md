<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4689: the download page checks its deploy copy against the live release

Status: accepted (owner decision). Replaces the "only when it is missing" rule of 2712.

The page shows `release.json` at once, then calls the GitHub API and shows that release instead when
its tag differs, older or newer. A refused or failed call changes nothing, so the rate limit that
motivated 2712 still cannot break the page. Why: two failed deploys left the page offering an old
release with no sign of it.
