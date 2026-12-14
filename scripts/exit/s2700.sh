#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2700 exit test: open debts are settled on their own thread, so a base-branch CI watch pass never
# waits for them; ancestry is answered from one rev-list per commit; a debt whose proof inputs are
# unchanged is not looked at again; which debts close, and their text, is unchanged (decision 2475).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# s2700' docs/stages/s2700.md
cargo test -q -p mason-daemon --lib anc::
cargo test -q -p mason-daemon --test it debt_settle_thread::
cargo test -q -p mason-daemon --test it debt_settle::
cargo test -q -p mason-daemon --test it debt_moot::
cargo test -q -p mason-daemon --test it ci_jobs_pay::
echo "OK s2700"
