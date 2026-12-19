# 2996: debts are repaid by tasks after a day, not by idle time

The idle pass ran only when no task waited for a runner, and debt runs were stopped whenever work waited, so debts stayed open. Now a debt open `repay_after` (24 h) past its task's landing gets a repay task, oldest first, at most `max_repay_tasks` (3) open; the task is task work and is never yielded. The idle pass is no longer scheduled and debt yielding is off.

A debt whose repay task failed or was canceled is not refiled automatically, to avoid a loop; the owner pays it by hand. Trust: `crates/daemon/src/suites/debts.rs` is protected; owner approval needed.
