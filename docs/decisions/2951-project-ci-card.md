# 2951: the CI card in each project card

Decision: each `ProjectCard` carries `ci` (`CiStatus { state, line, url, sha, since_ms }`), the
base branch's latest CI. `state` is `green`, `running`, `red`, `rerunning`, `unknown` or `none`
(the project has no `[ci]`).

- **Source.** The base-branch CI watch, at its own poll: it takes the newest push run of the base
  branch, asks the host once for that commit's runs (`BuildSystemAdapter::commit_runs`) and, for a
  red run only, its red jobs, then folds them in `crates/daemon/src/ci_card.rs` with
  `releases::ci_read::judge_runs` and `plan_red` (no second judge; `counts` was made `pub`). The
  reading is kept in the watch's saved state (`Saved.card`). A view reads that back; it makes no
  request.
- **Red / rerunning.** A red whose every red job never got a runner (plan `Rerun`) is `rerunning`
  and does not turn the card red. A second attempt that is runner-less again is `red`.
- **Stale.** A reading older than 3 x the project's `[ci] poll_s` is `unknown`, with the age in
  the line. A project with `[ci]` but no reading yet (no `[watch.ci]`) is `unknown`.
- **Health.** `red` counts as a red base (health rule 2); `rerunning` and `unknown` add nothing.
- **Colour.** Tokens `ci_green`, `ci_running`, `ci_red`, `ci_muted` (the status dot) and
  `ci_red_background`. Only `red` gives the CI card a red background (`CiCardTone.redBackground`
  in MonitorCore and Compose core). The project card's own tone is unchanged.
