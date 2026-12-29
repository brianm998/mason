# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py run(): a leftover child of a finished executable does not hold the shard; lines
are passed on while the executable runs; and a failed `--list` is tried again, then ends the
shard."""
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("test_shard", os.path.join(HERE, "..", "test-shard.py"))
shard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shard)


def alive(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


class RunTest(unittest.TestCase):
    def test_leftover_sleep_is_killed_and_named(self):
        with tempfile.TemporaryDirectory() as d:
            pidfile = os.path.join(d, "pid")
            script = f"echo ok; sleep 600 & echo $! > {pidfile}; exit 0"
            status, out = shard.run(["sh", "-c", script], d, dict(os.environ), drain=0.3)
            with open(pidfile) as f:
                pid = int(f.read())
            self.assertEqual(status, 0)
            self.assertIn("ok\n", out)
            self.assertIn(f"left running after sh: pid {pid} `sleep 600`", out)
            for _ in range(100):
                if not alive(pid):
                    break
                subprocess.run(["sleep", "0.1"])
            self.assertFalse(alive(pid))

    def test_clean_exit_names_nothing(self):
        status, out = shard.run(["sh", "-c", "echo fine; exit 4"], ".", dict(os.environ))
        self.assertEqual((status, out), (4, "fine\n"))

    def test_a_line_is_passed_on_while_the_program_runs(self):
        with tempfile.TemporaryDirectory() as d:
            go = os.path.join(d, "go")
            script = (f"echo first; printf sec; while [ ! -f {go} ]; do sleep 0.05; done; "
                      "echo ond; printf last")
            got = []

            def echo(text):
                got.append(text)
                open(go, "w").close()

            # The program ends only when `echo` ran; the limit only stops a failing test.
            status, out = shard.run(["sh", "-c", script], d, dict(os.environ), limit=60, echo=echo)
            self.assertEqual((status, out), (0, "first\nsecond\nlast"))
            self.assertEqual(got[0], "first\n")
            self.assertEqual("".join(got), out)
            self.assertTrue(all(t.endswith("\n") for t in got[:-1]), got)


# A libtest stand-in whose first FAILS `--list` calls fail.
FAKE = """#!/bin/sh
if [ "$1" = --list ]; then
    echo x >> listed
    [ "$(wc -l < listed)" -le FAILS ] && { echo boom; exit 1; }
    printf 'a: test\\n\\n1 test, 0 benchmarks\\n'
    exit 0
fi
echo "ran with: $*"
"""


class ListTest(unittest.TestCase):
    def shard(self, fails):
        with tempfile.TemporaryDirectory() as d:
            exe = os.path.join(d, "fake")
            with open(exe, "w") as f:
                f.write(FAKE.replace("FAILS", str(fails)))
            os.chmod(exe, 0o755)
            item = {"name": "fake", "src": "tests/fake.rs", "exe": "fake", "dir": d, "pkg": "p"}
            with open(os.path.join(d, "manifest.json"), "w") as f:
                json.dump({"items": [item]}, f)
            plan = os.path.join(d, "run.json")
            with open(plan, "w") as f:
                json.dump({"shards": 1, "shard_lists": [[]]}, f)
            p = subprocess.run([sys.executable, "-I", os.path.join(HERE, "..", "test-shard.py"),
                                "--run-json", plan, "--shard", "1", "--prebuilt", d,
                                "--", "cargo", "test", "--lib"], cwd=d, capture_output=True, text=True)
            with open(os.path.join(d, "listed")) as f:
                return p.returncode, p.stdout + p.stderr, len(f.readlines())

    def test_a_listing_that_fails_once_is_tried_again(self):
        rc, out, listed = self.shard(1)
        self.assertEqual((rc, listed), (0, 2), out)
        self.assertIn("ran with: --exact a", out)

    def test_a_listing_that_fails_twice_ends_the_shard(self):
        rc, out, listed = self.shard(2)
        self.assertEqual((rc, listed), (1, 2), out)
        self.assertRegex(out, r"`\S*fake --list` failed twice")
        self.assertIn("boom", out)
        self.assertNotIn("ran with", out)


if __name__ == "__main__":
    unittest.main()
