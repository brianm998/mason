# 2866: a red split is not waited for by a takeover

Decision: a red batch is not a takeover wait item in any round. A restart replays it from the
verdicts recorded in batch_runs (reopen.rs, #2089/#2970), so a takeover loses only the run in
flight. Rejected: pausing the split between runs, which needs landing.rs. Trust: update.rs is
PROTECTED (guards updates, rollback); owner approval is required.
