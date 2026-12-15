<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2570: Lease ids carry a boot epoch

Status: accepted

The ledger's id counter restarted at 1 on every daemon start, while a `mason run` client (kernel locks, `lease-<id>.lock`, release by id) outlives the daemon. Now the daemon reads, increments and atomically rewrites `<data>/lease-epoch` at start and seeds the ledger so ids are `epoch << 32 | n`. The epoch is 21 bits (wraps to 1), so ids stay below 2^53 and JSON clients read them exactly. The marker name carries the epoch through the id. At start, free markers of other epochs are removed; held ones belong to a live old client and stay.

`POST /leases/<id>/release` and `GET /leases/<id>` act on current-epoch ids only: another epoch answers `released:false, stale_epoch:true` (poll: `gone`). `Broker::lease_close_external` closes only `Meta::External` leases; a job lease, an adopted host or an outside holder answers 409 and is unchanged. Internal callers keep `lease_close`. The CLI prints one line on stderr for `stale_epoch` and does not fail.

Old clients' slot locks are already seen by the kernel-take path (a held slot is skipped), so no adoption is needed.

Not verified: `Broker::new` was not changed to take the epoch (a `set_epoch` call after construction avoids touching ~30 call sites); R1's adopted ids use the same counter, so they carry the epoch too. Slot-lock visibility is the existing behaviour, covered by existing tests, not a new one. No run of the checks was made by hand beyond run_check.
