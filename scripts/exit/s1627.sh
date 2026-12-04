#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1627 exit test: an adapter that reads neither CLAUDE.md nor skills (codex) gets both in
# its prompt, from the base commit of a project with a CLAUDE.md and a skill.
set -euo pipefail
cd "$(dirname "$0")/.."/..

grep -q '^Summary: ' docs/stages/s1627.md
cargo test -q -p mason-daemon --test it foreign_instructions
cargo test -q -p mason-daemon --lib prompts::tests::instructions_are_fenced_cut_and_not_doubled
cargo test -q -p mason-daemon --lib prompts::tests::the_skill_index_lists_names_and_descriptions
echo "OK s1627"
