# 3599: the covmap job finds a test's leftovers on macOS by `ps -E`

Context: a test that moves a child to its own session and exits leaves no parent or group link to
follow. The job marks every test's processes with `MASON_COVMAP_TAG`, but read it from `/proc`,
so on macOS nothing was found. Earlier fixes lengthened the test's wait, which cannot help a
child nobody signals.

Decision: on macOS, run `/bin/ps -Eww -axo pid=,command=` and take the pids with a word starting
with the tag.

Why: it needs no `unsafe` code, against `sysctl(KERN_PROCARGS2)`, and the process table is
already read with `/bin/ps`.

Consequence: macOS does not show the environment of SIP-protected system binaries, so such a
child is found only by the snapshot. A command argument that spells the tag would also match; the
tag holds the job's pid.
