#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# Stage 2594 exit test: test-shard.py over a tiny crate whose passing test leaves `sleep 600`
# behind ends promptly, reports the test passed, names the leftover, and kills it.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
test -f docs/stages/s2594.md
python3 -I scripts/tests/test_shard_run.py
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/crate/src" "$work/crate/.mason"
cat > "$work/crate/Cargo.toml" <<'T'
[package]
name = "leaky"
version = "0.0.0"
edition = "2021"
[workspace]
T
cat > "$work/crate/src/lib.rs" <<'T'
#[test]
fn leaves_a_sleep() {
    std::process::Command::new("sh")
        .args(["-c", "sleep 600 &"])
        .spawn()
        .unwrap()
        .wait()
        .unwrap();
}
T
echo '{"shards": 1, "shard_lists": [[]]}' > "$work/run.json"
root="$PWD"
cd "$work/crate"
python3 -I "$root/scripts/test-shard.py" --shards 1 --shard 1 --run-json "$work/run.json" -- cargo test --offline >"$work/out" 2>&1 || {
    cat "$work/out"
    echo "shard failed" >&2
    exit 1
}
cat "$work/out"
grep -q "left running after" "$work/out"
grep -q "sleep 600" "$work/out"
grep -q "test result: ok\|leaves_a_sleep" "$work/out"
if pgrep -f "sleep 600" -P 1 >/dev/null 2>&1 && ps -axo ppid=,command= | awk '$1==1 && /sleep 600/' | grep -q .; then
    echo "a leftover sleep 600 is still running" >&2
    exit 1
fi
echo "s2594 OK"
