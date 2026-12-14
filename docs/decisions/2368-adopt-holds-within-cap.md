# 2368: Adopt restart holds within the cap

Status: accepted (owner approval needed: sched.rs and remote.rs touch runner budgets and placement).

After a restart, running GitHub runs are counted in full, since they are out. Queued runs are counted only while their units fit the pool's cap; the rest are shown as waiting and promoted when they start or fit, but never ahead of a waiting landing request. A suite is placed only after the first node poll has answered or 30 s have passed, so it is not sent to GitHub for want of node data. Rejected: counting queued runs as zero units (hides real GitHub load).
