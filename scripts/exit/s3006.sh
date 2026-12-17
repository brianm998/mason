#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3006 exit test: owner debt-pay requests queue on the debt-pay thread and answer at once.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- --exact suites::evidence::pay_queue_tests::owner_requests_go_first_in_the_order_made_after_the_payment_in_progress suites::evidence::pay_queue_tests::an_owner_request_for_the_debt_being_paid_queues_nothing suites::evidence::pay_queue_tests::position_counts_the_payment_in_progress_and_the_debts_ahead views::landing_card_tests::a_queued_debt_reads_queued_to_pay_with_its_position
cargo test -q -p mason-daemon --test it -- --exact debt_requests::owner_requests_are_queued_and_answered_at_once_then_paid_in_order
cargo test -q -p mason-pipeline --bin mason -- --exact debt_run_report_tests::queued_exits_zero_with_the_hint debt_run_report_tests::paid_exits_zero_and_a_refusal_exits_one
echo "s3006 passed"
