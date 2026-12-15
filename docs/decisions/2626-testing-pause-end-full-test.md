<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2626: A testing pause ends with one forced full test, paid or ticketed

Status: accepted (waits for the owner: it changes `suites.rs` neighbours and landing hooks, both protected)

Turning testing off is safe only if testing comes back. When a pause ends, for any reason, one
full test of the project starts at the base tip with trigger `testing-pause`, forced so no quiet
window or runner share defers it. It reuses the project's full-CI schedule, so ticket filing,
grouping and `max_tickets` are the existing ones. A project without such a schedule runs every
suite of the batch and clients tiers whole.

Green pays the pause's debts directly (they are `tests:all` debts that no per-suite green would
close from a GitHub run). Red leaves them owed and raises one needs_you card naming the tickets;
the debts then close through the ordinary later green runs.

State is not kept beside the store: the cards are computed from the pause row and the full-test
row (its note holds what was filed), so a restart loses nothing but the thread that follows a
GitHub run, which the schedule's own follow state already covers.

Not verified: behaviour across a daemon restart between the end and the full test's start (the
thread is not resumed; the owner can run `mason schedule run <project>/full-ci --force`).
