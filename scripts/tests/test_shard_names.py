# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py split_libtest(): flags stay as received, names are separated, --exact is reported."""
import importlib.util
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("test_shard", os.path.join(HERE, "..", "test-shard.py"))
shard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shard)


class SplitLibtest(unittest.TestCase):
    def test_names_are_separated_from_flags(self):
        self.assertEqual(shard.split_libtest(["mod_a::", "-q", "one"]), (["-q"], ["mod_a::", "one"], False))

    def test_exact_is_removed_and_reported(self):
        self.assertEqual(shard.split_libtest(["--exact", "a", "--nocapture"]), (["--nocapture"], ["a"], True))

    def test_flags_with_values_keep_them(self):
        got = shard.split_libtest(["--skip", "slow", "--test-threads", "2", "x", "--format", "terse"])
        self.assertEqual(got, (["--skip", "slow", "--test-threads", "2", "--format", "terse"], ["x"], False))

    def test_unstable_options_pass_through_untouched(self):
        words = ["-Z", "unstable-options", "--report-time"]
        self.assertEqual(shard.split_libtest(words), (words, [], False))

    def test_report_time_with_separate_value(self):
        self.assertEqual(shard.split_libtest(["--report-time", "colored", "n"]),
                         (["--report-time", "colored"], ["n"], False))

    def test_equals_form_is_one_flag(self):
        self.assertEqual(shard.split_libtest(["--test-threads=3", "n"]), (["--test-threads=3"], ["n"], False))

    def test_matching_is_substring_or_equality(self):
        self.assertTrue(shard.name_matches("mod_a::t1", ["mod_a::"], False))
        self.assertFalse(shard.name_matches("mod_a::t1", ["mod_a::"], True))
        self.assertTrue(shard.name_matches("mod_a::t1", ["mod_a::t1"], True))


if __name__ == "__main__":
    unittest.main()
