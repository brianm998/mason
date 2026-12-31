#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# Node job cleanup leaves an unrelated Gradle daemon running.
set -euo pipefail

if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
    echo "s2712 skipped: MASON_SKIP_COMPOSE is set or gradle is missing"
    exit 0
fi

cd "$(dirname "$0")/../.."
fixture=$(mktemp -d "${TMPDIR:-/tmp}/mason-s2712.XXXXXXXX")
gradle_home="$fixture/gradle-home"
project="$fixture/project"
cleanup() {
    gradle --gradle-user-home "$gradle_home" --stop || true
    rm -rf -- "$fixture"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p "$project"
cat > "$project/settings.gradle" <<'EOF'
rootProject.name = 'node-cleanup-probe'
EOF
cat > "$project/build.gradle" <<'EOF'
tasks.register('recordDaemonPid') {
    doLast {
        file('daemon.pid').text = ProcessHandle.current().pid().toString()
    }
}
EOF

record_pid() {
    gradle --gradle-user-home "$gradle_home" --project-dir "$project" \
        --offline --daemon --console=plain recordDaemonPid
}

record_pid
before=$(cat "$project/daemon.pid")
rm -- "$project/daemon.pid"

cargo test -p mason-daemon --test nodes \
    a_node_without_origin_base_is_a_node_failure_and_node_sync_restores_it -- --exact
cargo test -p mason-daemon --test nodes \
    a_replay_takes_the_kept_results_of_a_split_run -- --exact

record_pid
after=$(cat "$project/daemon.pid")
if [ "$before" != "$after" ]; then
    echo "s2712 failed: node jobs ran between Gradle daemon PIDs $before and $after" >&2
    exit 1
fi
echo "s2712 OK: Gradle daemon $after survived the node jobs"
