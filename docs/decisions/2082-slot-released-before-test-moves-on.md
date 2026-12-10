# 2082: The warm-slots test waits for the slot, the daemon's order is unchanged

Status: accepted (task #2281)

A node job is `done` before its slot is free: leftovers are stopped first, so no other job is in
the slot meanwhile. The flaky test fixed in s2307 now waits for the slot to be given back
(`Jobs::slot_held`) instead of changing that order, because stopping leftovers before reporting
done would delay every result by the leftover scan.

Left open: a coordinator's follow-up check started in that gap gets a colder slot. Reporting done
after `free_slot`, or letting `take_slot` wait briefly for a key's own slot, would close it; that is
a separate change.
