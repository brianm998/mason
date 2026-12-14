<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2501: the Releases page shows all projects

Status: accepted.

The Swift Releases page asked for a project before showing anything. It now uses the daemon's
per-project entries: one card per train of each configured project, plus one "Not set up" card
listing the rest, each with a Set up release button that asks the existing confirmation for that
project. A selected project narrows the page to its cards or its setup entry. The sidebar block
lists one row per configured train instead of the hint. The Compose client mirrors the ids and strings.
