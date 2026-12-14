#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run the thread regression, or sample the complete nightly shard with --shard-3.
set -euo pipefail
cd "$(dirname "$0")/../.."
mode=${1:-regression}
case "$mode" in
  regression|--shard-3) ;;
  *) echo "usage: $0 [--shard-3]" >&2; exit 2 ;;
esac

source scripts/lib-target-dir.sh
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cargo test -p mason-daemon --test it --no-run --message-format=json >"$scratch/cargo.json"

python3 -I - "$scratch" "$mode" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys
import time

scratch = Path(sys.argv[1])
full_shard = sys.argv[2] == "--shard-3"
with (scratch / "cargo.json").open() as messages:
    binaries = [
        msg["executable"]
        for line in messages
        if (msg := json.loads(line)).get("reason") == "compiler-artifact"
        and msg["target"]["name"] == "it"
        and msg["profile"]["test"]
        and msg.get("executable")
    ]
(binary,) = binaries
listed = subprocess.check_output([binary, "--list", "--format", "terse"], text=True)
if full_shard:
    listing = scratch / "list"
    listing.write_text(listed)
    tests = subprocess.check_output(
        ["bash", "scripts/daemon-shard.sh", "3", "3", str(listing)], text=True
    ).splitlines()
else:
    modules = {
        "announce", "apns", "attention", "blockers", "ci_schedule", "ci_watch",
        "daemon_teardown", "notify", "owner_actions", "projsettings",
        "release_commands", "release_runner", "settings",
    }
    tests = [
        line.removesuffix(": test")
        for line in listed.splitlines()
        if line.endswith(": test") and line.split("::", 1)[0] in modules
    ]

if len(tests) < 150:
    sys.exit(f"expected at least 150 daemon integration tests, found {len(tests)}")

def thread_count(pid):
    if sys.platform == "darwin":
        rows = subprocess.run(
            ["ps", "-M", "-p", str(pid)], capture_output=True, text=True
        )
        if rows.returncode:
            return 0
        return len(rows.stdout.splitlines()) - 1  # drop the header
    if sys.platform.startswith("linux"):
        try:
            return sum(1 for _ in Path(f"/proc/{pid}/task").iterdir())
        except FileNotFoundError:
            return 0
    raise RuntimeError(f"no live thread sampler for {sys.platform}")

concurrency = 3 if full_shard else 1
print(f"sampling {len(tests)} daemon integration tests on {concurrency} test threads", flush=True)
daemon_samples = scratch / "daemons"
env = dict(os.environ, MASON_TEST_DAEMON_SAMPLES=str(daemon_samples.resolve()))
peak = 0

def peak_daemons():
    if not daemon_samples.exists():
        return 0
    return max((int(line) for line in daemon_samples.read_text().splitlines() if line), default=0)

next_report = time.monotonic() + 30
with subprocess.Popen(
    [binary, "--test-threads", str(concurrency), "--exact", *tests], env=env
) as suite:
    while suite.poll() is None:
        peak = max(peak, thread_count(suite.pid))
        now = time.monotonic()
        if full_shard and now >= next_report:
            print(f"sampled peak threads={peak}, live daemons={peak_daemons()}", flush=True)
            next_report = now + 30
        time.sleep(0.1)
    status = suite.returncode

daemons = peak_daemons()
print(f"peak threads={peak}, peak live fixture daemons={daemons}")
if not peak or not daemons:
    sys.exit("thread or daemon sampler collected no data")
if not full_shard and peak > 160:
    sys.exit(f"peak thread count {peak} exceeded the limit of 160")
sys.exit(status if status >= 0 else 128 - status)
PY
