#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2326 exit test (task 2270): a slowdown finding starts one read-only cause session with the
# playbook and the gathered facts. The daemon tests use the fake adapter and script its reply:
#   a_slowdown_gets_one_card_with_the_playbook_and_its_facts_saved
#       (seeds a slowdown finding, scripts the session's reply, checks one cause card exists for
#        the key `slow:scratch:step:test`, the prompt names the playbook and the start, and
#        facts.json names the series and its start next to answer.json)
#   a_second_finding_of_the_same_key_joins_the_card_and_a_false_alarm_closes_both
#       (a second finding joins the card instead of starting a session; the false-alarm option
#        closes both findings with the reason)
#   the_card_asks_about_the_series_and_puts_the_recommended_option_first
# and the unit tests of the key, the budget and the rendered facts.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it slowdown_cause::
cargo test -q -p mason-daemon --lib diagcause::
cargo test -q -p mason-daemon --lib diagslow::
echo "s2326 OK"
