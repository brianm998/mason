#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2467: Codex steps run in the resolved worktree with its git dirs writable.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$(cargo test -p mason-adapters codex:: 2>&1) || { echo "$out"; exit 1; }
for t in the_workdir_is_resolved_and_a_linked_worktrees_git_dirs_are_writable \
  a_plain_checkout_adds_no_directory the_symlinked_root_refusal_is_an_environment_failure; do
  echo "$out" | grep -q "$t ... ok" || { echo "missing or red: $t"; exit 1; }
done
