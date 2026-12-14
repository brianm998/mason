<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2538: Setup label counts open steps

Status: accepted

The label is built from the daemon's `passed` field (true when passed or skipped). Open steps give "N steps for you"; none open gives "All N steps done" or "Step done". A step with no check stays open until the owner passes it, as the daemon reports.
