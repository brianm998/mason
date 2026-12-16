<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2676: Hosts as cards in the Compose monitor

Status: accepted.

The Compose desktop monitor now draws Home's Hosts section like the Swift one (decision 2519): a
card per host, a shared task card per task grouped by `Hosts.cards`, plain cards for runs no task
owns. The rules are a direct port of the Swift `Hosts`, so both clients say the same words for the
same input. The task page's "Running on" line came along because `running_on` is already in the
view. `clients/features.toml` (protected) changes one value, `home-hosts` compose = "done", and drops
the `platform_reason` that only explained the gap; no gate was touched.
