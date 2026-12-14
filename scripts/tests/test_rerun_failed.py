# SPDX-License-Identifier: GPL-3.0-or-later
"""rerun-failed.py: map a saved cargo test log to per-target rerun commands."""
import importlib.util
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("rerun_failed", os.path.join(HERE, "..", "rerun-failed.py"))
rf = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rf)

PKGS = {"daemon": "mason-daemon", "core": "mason-core"}

LOG = """\
   Compiling mason-core v0.1.0
     Running unittests src/lib.rs (target/debug/deps/mason_core-0123456789abcdef)
running 3 tests
test event::a ... ok
test event::tests::bad ... FAILED
test other ... ok

failures:
    event::tests::bad

     Running tests/it/main.rs (target/debug/deps/it-fedcba9876543210)
test suite::x::one ... FAILED
test suite::x::two ... ok
test suite::y::three ... FAILED
test suite::y::three ... FAILED
mason-world-timeout 120000 suite::z::four held by: suite::x::one (130 s)

     Running tests/clean.rs (target/debug/deps/clean-0123456789abcdef)
test fine ... ok
"""


def lines(text):
    return text.splitlines(True)


class RerunTest(unittest.TestCase):
    def run_log(self, text, pkgs=PKGS):
        groups, warns = rf.parse(lines(text), pkgs)
        return groups, warns

    def test_two_binaries_with_failures(self):
        groups, warns = self.run_log(
            LOG.replace("Running unittests src/lib.rs", "Running unittests crates/core/src/lib.rs")
        )
        self.assertEqual(groups[("mason-core", ("--lib",))], ["event::tests::bad"])
        # tests/it/main.rs has no crate prefix and an ambiguous binary name: warned, skipped
        self.assertTrue(any("tests/it/main.rs" in w for w in warns))

    def test_prefixed_paths_world_timeout_dedup_and_clean_binary(self):
        text = LOG.replace("Running unittests src/lib.rs", "Running unittests crates/core/src/lib.rs")
        text = text.replace("Running tests/", "Running crates/daemon/tests/")
        groups, warns = self.run_log(text)
        self.assertEqual(warns, [])
        self.assertEqual(groups[("mason-core", ("--lib",))], ["event::tests::bad"])
        self.assertEqual(
            groups[("mason-daemon", ("--test", "it"))],
            ["suite::x::one", "suite::y::three", "suite::z::four"],
        )
        self.assertNotIn(("mason-daemon", ("--test", "clean")), groups)

    def test_commands_and_options(self):
        groups = {("mason-core", ("--lib",)): ["a::b", "c"]}
        cmds = rf.commands(groups, ["slow"], ["--config", "x=1"], 4)
        self.assertEqual(len(cmds), 1)
        self.assertEqual(
            cmds[0][1],
            ["cargo", "test", "-p", "mason-core", "--lib", "--config", "x=1", "--", "--exact",
             "a::b", "c", "--skip", "slow", "--test-threads", "4"],
        )

    def test_chunking(self):
        names = [f"t{i}" for i in range(rf.CHUNK + 1)]
        cmds = rf.commands({("p", ("--lib",)): names}, [], [], None)
        self.assertEqual([c[0][2] for c in cmds], [rf.CHUNK, 1])

    def test_no_failures_no_commands(self):
        groups, _ = self.run_log("     Running tests/clean.rs (target/debug/deps/clean-0123456789abcdef)\ntest a ... ok\n")
        self.assertEqual(rf.commands(groups, [], [], None), [])

    def test_target_mapping(self):
        t = rf.target_for
        self.assertEqual(t("src/main.rs", "mason_daemon", "mason-daemon", True), ["--bin", "mason-daemon"])
        self.assertEqual(t("src/bin/tool.rs", "tool", "p", True), ["--bin", "tool"])
        self.assertEqual(t("tests/world_slots.rs", "world_slots", "p", False), ["--test", "world_slots"])
        self.assertEqual(t("tests/it/main.rs", "it", "p", False), ["--test", "it"])
        self.assertIsNone(t("benches/x.rs", "x", "p", False))

    def test_real_workspace_packages(self):
        pkgs = rf.workspace_packages()
        self.assertEqual(pkgs.get("daemon"), "mason-daemon")


if __name__ == "__main__":
    unittest.main()
