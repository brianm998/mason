<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4194: landing picks a member's passed tests over the files both sides changed

Owner, 2026-12-28 (#4446).

**Problem.** Since landing leaves out what a member already passed (decision 2965), it asked the
selection about every file that differs from the member's tested tree. The base nearly always
gained a change under `crates/daemon/src/`, so nearly every passed test ran again (8,513 of 8,785
on one batch), 30 to 45 minutes each time, in a serial line.

**Decision.** `member_passes = "overlap"` asks only about the files the member changed itself,
plus those a conflict resolver or a fix-forward commit wrote for the batch. The default stays
`"selection"`.

**Trade-off.** Two changes that share no file can break a test together and land. The base's
change was tested when it landed and the member's on its tree; the meeting is covered after the
landing, where the post-land run runs the batch tier on the new tip and reverts or files a fix by
the existing rules. Such a batch records no whole green and pays no debt.
