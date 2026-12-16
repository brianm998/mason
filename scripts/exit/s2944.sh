#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2944 exit test (R9, decision 2696): the push CI's `lint` job skips fmt, clippy and the SPDX
# check when landing posted `mason/lint` on the pushed commit. The workflow cannot run here, so
# its shape is checked statically; then the cargo tests that prove the posting side run, each
# named with --exact so a filter that matches no test cannot pass.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

python3 -I - <<'PY'
import re, sys
text = open(".github/workflows/ci.yml").read()

def job(name):
    m = re.search(r"^  %s:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)" % re.escape(name), text, re.S | re.M)
    if not m:
        sys.exit("ci.yml has no job " + name)
    return m.group(1)

def steps(body):
    parts = re.split(r"^      - ", body, flags=re.M)[1:]
    return parts

cond = "steps.landed.outputs.landed_lint != 'true'"
lint = job("lint")
if "statuses: read" not in lint or "contents: read" not in lint:
    sys.exit("the lint job must declare contents: read and statuses: read")
if "id: landed" not in lint or "landed_lint=$landed" not in lint:
    sys.exit("the lint job has no landed step that sets landed_lint")
if "landed=false" not in lint:
    sys.exit("the landed step must start from false")
if "refs/heads/develop" not in lint or "GITHUB_EVENT_NAME\" = push" not in lint:
    sys.exit("the landed step must only look on a push to develop")
if "mason/lint" not in lint:
    sys.exit("the landed step must read the mason/lint status")

skipped = ["cargo fmt --all --check", "cargo clippy --workspace", "scripts/check-spdx.sh"]
always = ["scripts/check-action-pins.sh", "-- features", "-- tokens --check",
          "-- mascot --check", "cargo-deny-action"]
st = steps(lint)
for want in skipped:
    hit = [s for s in st if want in s]
    if len(hit) != 1 or cond not in hit[0]:
        sys.exit("step %r must carry the landed_lint condition" % want)
for want in always:
    hit = [s for s in st if want in s]
    if len(hit) != 1 or "landed_lint" in hit[0]:
        sys.exit("step %r must run always" % want)
if re.search(r"^    if:", job("windows"), re.M) or "landed_lint" in job("windows"):
    sys.exit("the windows job must not be skipped")
print("ci.yml static checks ok")
PY

bash scripts/check-workflows.sh
bash scripts/check-action-pins.sh

cargo test -q -p mason-adapters --test github -- --exact post_commit_status_posts_the_context_and_state_on_the_sha
cargo test -q -p mason-daemon --lib -- --exact \
  landing::tests::lint_status_plan_posts_on_a_fast_forward_green_batch \
  landing::tests::lint_status_plan_posts_nothing_on_a_merge_commit \
  landing::tests::lint_status_plan_posts_nothing_on_a_red_lint \
  landing::tests::lint_status_plan_posts_nothing_on_a_skipped_lint \
  landing::tests::windows_check_status_only_when_that_suite_ran
echo "s2944 ok"
