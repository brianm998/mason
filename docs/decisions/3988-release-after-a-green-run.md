# 3988: a release schedule can build the commit a green workflow run tested

Task #4142. A project whose release guard wants a slow test run on the commit (star's full
Gherkin run) cannot use `at` or `when_drained`: both build the tip, which has moved on by the
time the run ends.

## Rules

- `after_run = { workflow, run_name }` on a registration `kind = "release"` schedule is a trigger
  by itself, refused with `at` or `when_drained`.
- Due when the newest green run of that title on the base branch tested a commit that strictly
  descends from the newest build's `base_sha` and holds more than release commits (else each
  release's own bump commit, once tested, would start the next release).
- A build is pinned when its record's `trigger` is `after-run`; its `base_sha` is the commit.
  No new event field: only the schedule can set that trigger. A retry that makes a new build
  gets a `retry` trigger and builds the tip, judged as any other.
- The gate of a pinned build reads that commit's CI and asks that it is on the remote base.
  `base_red` and "local base equals remote base" describe the tip and do not apply. The running
  build, secrets, version and step-name checks are unchanged.
- Off the base's head, the bump commit is not pushed to the base. GitHub takes only a commit it
  has as a draft's `target_commitish`, so the commit is pushed to `refs/mason/release/<tag>`
  (neither branch nor tag, so no workflow starts) and that ref is deleted once the tag is out.

## Trade-offs

- The runs are read by the schedule itself (at most every 10 minutes, with `If-None-Match`): the
  CI watch's run list has no run titles, and `ci_schedule` reads only while it follows a run.
- Only the newest 100 runs of the workflow on the base branch are looked at.
