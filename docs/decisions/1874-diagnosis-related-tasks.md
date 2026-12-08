# 1874: diagnosis is shown related tasks; duplicate filings wait

Context: diagnosis #258 of star #1744 recommended filing a ticket that star #2070 already covered.
The agent was never shown open tasks and the dedupe only compared proposal rows.

Decision: show the agent related tasks; compare an agent's filing with all live tasks; turn a
refused duplicate `file_task` into `wait_for` on the named task. Cause cards keep refusing, so the
owner sees the ticket named. `proposals.rs` is not protected; the change only refuses more filings.
