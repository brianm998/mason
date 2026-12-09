# 1934: Lines the base removed and restored are not the branch's drop

Decision: the dropped-line check excuses lines the base removed between a merged base commit `b` and `last`, the newest base commit the branch has merged.

Which lines this stops counting: lines that are in a merged base commit and in the base tip, yet missing from the branch because the branch merged the base's removal of them and not yet the revert (star #1744). The base took them, and the next merge brings them back. The batch audit at `crates/landing/src/batch.rs` audits the merge of the branch with the base tip, so a line still missing after that merge is still caught there. Lines the branch's own conflict resolution drops that the base still has at `last` are still reported.

Item 2 of the ticket (counting lines missing from merge-base(branch, tip)) is not built separately: once `b..last` removals are excused, every line it described is excused, so what remains reported is real. The feedback wording therefore needs no "merge the base again" variant. Not verified: the full test run; the test step does that.

Trust: changes `crates/landing/src/audit.rs` and `crates/daemon/src/landing.rs`, both protected; this loosens a landing gate and needs the owner's approval.
