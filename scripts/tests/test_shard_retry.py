# SPDX-License-Identifier: GPL-3.0-or-later
"""scripts/test-shard.py retries a failed test once in place (decision 2754).

Run: python3 -I scripts/tests/test_shard_retry.py
The fixture crate is built in a temp directory. Nothing here measures time.
"""

import os
import subprocess
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SHARD = os.path.join(ROOT, "scripts", "test-shard.py")

FLAKY = r'''
use std::path::PathBuf;
fn dir() -> PathBuf { PathBuf::from(std::env::var("FX_DIR").unwrap()) }
#[test] fn flaky() {
    let m = dir().join("flaky.marker");
    if !m.exists() { std::fs::write(&m, "x").unwrap(); panic!("first run fails"); }
}
#[test] fn always() { panic!("always fails"); }
#[test] fn steady() {
    let c = dir().join("steady.count");
    let n = std::fs::read_to_string(&c).map(|s| s.len()).unwrap_or(0);
    std::fs::write(&c, "x".repeat(n + 1)).unwrap();
}
'''
MANY = "\n".join(f"#[test] fn bad{i}() {{ panic!(\"no\"); }}" for i in range(21))
SLOW = '#[test] fn slow() { std::thread::sleep(std::time::Duration::from_secs(120)); }\n'


class ShardRetry(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        t = cls.tmp.name
        cls.fx = os.path.join(t, "fx")
        os.makedirs(os.path.join(cls.fx, "src"))
        os.makedirs(os.path.join(cls.fx, "tests"))
        os.makedirs(os.path.join(cls.fx, ".mason"))
        os.makedirs(os.path.join(t, "state"))
        with open(os.path.join(cls.fx, "Cargo.toml"), "w") as f:
            f.write('[package]\nname = "scratch"\nversion = "0.1.0"\nedition = "2021"\n')
        with open(os.path.join(cls.fx, "src", "lib.rs"), "w") as f:
            f.write("")
        for name, body in (("flaky", FLAKY), ("many", MANY), ("slow", SLOW)):
            with open(os.path.join(cls.fx, "tests", name + ".rs"), "w") as f:
                f.write(body)
        with open(os.path.join(cls.fx, ".mason", "run.json"), "w") as f:
            f.write('{"shards": 1, "shard_lists": [[]]}')
        cls.env = dict(os.environ, CARGO_TARGET_DIR=os.path.join(t, "target"),
                       FX_DIR=os.path.join(t, "state"))
        cls.env.pop("MASON_TEST_EXE_LIMIT_S", None)

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def shard(self, target, *libtest, **extra):
        env = dict(self.env, **extra)
        tail = ["--", *libtest] if libtest else []
        p = subprocess.run([sys.executable, "-I", SHARD, "--shard", "1", "--", "cargo", "test",
                            "--test", target, *tail], cwd=self.fx, env=env, capture_output=True,
                           text=True)
        return p.returncode, p.stdout + p.stderr

    def forget_runs(self):
        for name in ("flaky.marker", "steady.count"):
            try:
                os.remove(os.path.join(self.env["FX_DIR"], name))
            except FileNotFoundError:
                pass

    def test_timed_lines_are_retried_and_marked(self):
        self.forget_runs()
        rc, out = self.shard("flaky", "-Z", "unstable-options", "--report-time")
        self.assertEqual(rc, 1, out)
        self.assertRegex(out, r"test flaky \.\.\. FAILED <")
        self.assertRegex(out, r"test steady \.\.\. ok <")
        self.assertIn("test-shard: rerun in place: flaky: ok", out)
        self.assertIn("test-shard: rerun in place: always: FAILED", out)

    def test_flaky_passes_in_place_and_always_fails(self):
        self.forget_runs()
        rc, out = self.shard("flaky")
        self.assertEqual(rc, 1, out)
        self.assertIn("test-shard: rerun in place: flaky: ok", out)
        self.assertIn("test-shard: rerun in place: always: FAILED", out)
        self.assertNotIn("rerun in place: steady", out)
        # The first run's lines stay; the retry's libtest lines are not printed.
        self.assertEqual(out.count("test flaky ... FAILED"), 1, out)
        self.assertEqual(out.count("test always ... FAILED"), 1, out)
        self.assertNotIn("test flaky ... ok", out)
        self.assertEqual(out.count("test steady ... ok"), 1, out)
        with open(os.path.join(self.env["FX_DIR"], "steady.count")) as f:
            self.assertEqual(len(f.read()), 1, "the passing test ran once")
        self.assertIn("2 rerun in place", out)

    def test_more_than_twenty_failures_print_no_marks(self):
        rc, out = self.shard("many")
        self.assertEqual(rc, 1, out)
        self.assertEqual(out.count("... FAILED"), 21, out)
        self.assertNotIn("rerun in place", out)

    def test_a_timeout_prints_no_marks(self):
        rc, out = self.shard("slow", MASON_TEST_EXE_LIMIT_S="3")
        self.assertEqual(rc, 1, out)
        self.assertIn("timed out", out)
        self.assertNotIn("rerun in place", out)


if __name__ == "__main__":
    unittest.main()
