<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2519: Home's Hosts as cards

Status: accepted.

Home's Hosts section read as a log. It now draws one card per host with the shared task card per
task. Runs are grouped by task id in `Hosts.cards`, so the Compose and Android clients can mirror
the same rules: cards ordered by earliest `since_ms`, runs no task owns listed apart. Only
`clients/features.toml`'s `home-hosts` description changed (a protected file; no gate touched).
