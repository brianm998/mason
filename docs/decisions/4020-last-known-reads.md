# 4020: tasks go by the last known file reads; landing does not

**Context.** File reads are recorded only with `strace` (Linux). The map is made on macOS, so a
change to a non-Rust file ran whole every binary it could reach.

**Decision.**

1. Read records are separate from function records and carry their own commit and date. A map
   made without `strace` never clears them.
2. A weekly GitHub Linux run, also on demand, measures them; nothing else is taken from it. It is
   a run for another platform, which the owner allows GitHub for; approving this change confirms
   that it counts.
3. A task's checks and test step pick by the last known records, however old (the rule of
   0cddbf8c06 for stale entries), plus every test with no record.
4. The landing batch uses reads only when they are of the map's own commit, as before.

**Trade-off.** A task can miss a test that began to open a file since the reads were measured.
The landing batch runs the binaries whole, so nothing lands on old read data. The cost is one
run of all tests on up to 10 runners a week.

**Also.** Reads pick nothing more than before for Rust changes, new files and ignored paths
(docs, clients); only the changes that used to run whole use the old records.
