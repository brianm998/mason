# 3096: pollers read git by the commit a ref names, and git and HTTP have a budget of 30 and 20 a minute

Status: proposed (task 3298); the budget numbers and the edits to `landing.rs` and `attention.rs`
(both in `PROTECTED`) wait for the owner's approval.

**Decision.**
- A read at a base ref (`git show <ref>:<path>`) is kept by (repo, commit, path)
  (`tip_cache::show`). The commit is read from the ref files (`file_hold::read_ref`, as `anc.rs`
  does); git runs only when the commit moved. `releases::version::show` uses it.
- `landing.rs` `CONFIG_TEXTS` was keyed correctly but held 8 entries, evicted oldest first. With 9
  projects every read evicted the entry the next project needed, so it missed on every pass.
  It now holds 64.
- `existing_branches` answers from the ref files when the repository has a `.git` directory;
  `ci_watch` and `outside_push` read the base tip the same way and ask git only when they cannot.
- `Daemon::fetch_remote_if_older_than`: the outside-push watch shares the definition watcher's
  fetch (any fetch of that repository that started less than `fetch_interval` ago counts).
  `fetch_interval` is now 120 s (was 60 s).
- `repo_state::DEFAULT_SPAWN_BUDGET` is 30 and a new `DEFAULT_HTTP_BUDGET` is 20.
  `repo_state::alerts` is called from `attention::alerts_now`, and an episode's alert stands for as
  long as the rate is over the budget (it used to be returned once, which the alert table would
  have cleared on the next pass).
- Every request through `adapter-api` `Curl::run` is counted per call site (`http::count_call`,
  `calls_per_minute`); `/status` has `http_calls` and `mason status` prints `http calls/min`.

**Why the gate edits.** `landing.rs` (cache size, `existing_branches`) and `attention.rs` (the
call to `repo_state::alerts`) are needed to make idle polling cheap and to make the budget
alert reachable. No pass decides anything differently; only how often it reads.

**Amended (s901877).** The HTTP budget counts only requests that use quota (not those answered
304) and counts them by caller name, not call site: every GitHub request has the same call site.
