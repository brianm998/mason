# 3930: the object prune keeps the sets of every executable still in `deps`

Status: accepted (task #4104). Amends the rule of 0482 and 0561.

**Problem.** `a_panicking_test_names_file_and_line` flaked. On macOS a backtrace's `at file:line`
frames are read from the `.rcgu.o` files beside the executable. The prune kept one set per crate
name, the newest. Executables of other hashes stay runnable: cargo finds them fresh and does not
write their objects again. That covers another feature set in the same shared directory, and
crate names that several packages use (`conformance`, `mason`, `nodes`).

**Decision.** `taskcache::prune_objects` removes no object of a unit that still has an executable
(`debug/deps/<crate>-<hash>`). `stale_objects` and its grace rules are unchanged, so a set with no
executable is pruned as before.

**Cost.** Cargo never removes an old executable, so its objects stay until the directory goes, by
the 8 MB bound of 0561 or with its task. Measured on pronghorn on 2026-12-26 in the directories as
they then stood ("kept by this rule" is units only this rule keeps):

| directory | executables | kept by this rule | objects, old rule | objects, new rule | `deps` bytes then |
|---|---|---|---|---|---|
| mason-b0 | 416 | 277 | 153,486 | 330,628 | 12,763,264 |
| mason-b1 | 200 | 67 | 36,274 | 53,764 | 2,186,880 |
| mason-b2 | 294 | 152 | 81,853 | 137,558 | 5,576,352 |
| mason-postland | 167 | 19 | 159,386 | 172,777 | 6,925,728 |
| mason-postland-2 | 167 | 19 | 86,496 | 93,125 | 3,756,896 |
| base-cargo-workspace | 168 | 24 | 46,916 | 50,226 | 1,742,432 |
| base-cargo-workspace-t | 167 | 21 | 101,956 | 104,691 | 3,478,624 |
| task 3698 | 314 | 165 | 34,213 | 51,988 | 1,846,976 |
| task 3986 | 179 | 24 | 49,707 | 56,472 | 2,127,744 |

"Old rule" is what a prune would leave at that moment. An entry is about 32 bytes, so `mason-b0`
(about 10.6 MB of entries under the new rule, and already over the bound when measured) is the
kind of directory that will now be renamed aside, and build cold, more often.

**Rejected.** Keeping only the newest N executables of a name: with N of 4 to 8 `mason-b0` still
held 304,000 to 318,000 objects. Removing an old executable along with its objects: several
current test binaries share a crate name, so they would be linked again on every build.
