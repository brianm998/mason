# SPDX-License-Identifier: GPL-3.0-or-later
"""test-names.sh: a result split from its test's name by a stderr line is kept under that name."""
import os
import subprocess
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "test-names.sh")
KEEPS = "ci_schedule::a_full_run_keeps_its_macos_legs_when_the_macos_pool_is_free"

# The first five lines are CI run 52935783600, daemon shard 3.
LOG = f"""\
mason-world-wait 436 {KEEPS}
mason-world-wait 296 ci_schedule::a_real_failure_on_the_current_head_is_rerun_once
test ci_runnerless_rerun::after_three_reruns_the_card_is_unknown_with_one_alert ... ok
test {KEEPS} ... mason-world-wait 242 ci_schedule::a_run_cancelled_by_hand_is_not_rerun_and_files_nothing
ok
mason-world-wait 263 ci_schedule::a_superseded_red_already_named_by_an_open_task_is_not_filed_again
ok
test a::bad ... mason-world-wait 1 a::b
mason-world-wait 2 a::c
FAILED
test a::skip ... ignored, needs a device
test a::late_skip ... mason-world-wait 3 a::d
ignored
test a::never_finished ... mason-world-wait 4 a::e

test result: ok. 3 passed
ok
"""


class TestNames(unittest.TestCase):
    def test_results_are_kept_under_their_names(self):
        out = subprocess.run(["bash", SCRIPT], input=LOG, capture_output=True, text=True, check=True).stdout
        self.assertEqual(out.splitlines(), [
            "test ci_runnerless_rerun::after_three_reruns_the_card_is_unknown_with_one_alert ... ok",
            f"test {KEEPS} ... ok",
            "test a::bad ... FAILED",
            "test a::skip ... ignored, needs a device",
            "test a::late_skip ... ignored",
        ])


if __name__ == "__main__":
    unittest.main()
