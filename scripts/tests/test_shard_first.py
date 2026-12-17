# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py: the names of `first` in run.json run before the others in each executable, a red
there stops the shard, and no test runs twice (decision 2752)."""
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "..", "test-shard.py")

FAKE_CARGO = """#!/usr/bin/env python3
import json, os, sys
root = os.environ["FAKE_ROOT"]
for name in ("alpha", "beta"):
    print(json.dumps({"reason": "compiler-artifact", "profile": {"test": True},
        "executable": os.path.join(root, name),
        "manifest_path": os.path.join(root, "Cargo.toml"),
        "package_id": "path+file:///x#pkg@0.1.0",
        "target": {"name": name, "src_path": os.path.join(root, "src", name + ".rs"), "kind": ["lib"]}}))
"""

# An executable: `--list` lists its tests; `--exact names` runs them, logging each, failing the
# ones named in the FAIL environment variable.
FAKE_EXE = """#!/usr/bin/env python3
import os, sys
TESTS = {tests!r}
args = sys.argv[1:]
if args[:1] == ["--list"]:
    for t in TESTS:
        print(t + ": test")
    sys.exit(0)
names = [a for a in args if not a.startswith("-")]
bad = os.environ.get("FAIL", "").split()
rc = 0
for n in names:
    with open(os.environ["RUN_LOG"], "a") as f:
        f.write(n + "\\n")
    ok = n not in bad
    print("test %s ... %s" % (n, "ok" if ok else "FAILED"))
    rc = rc or (0 if ok else 1)
sys.exit(rc)
"""

ALPHA = ["a1", "a2", "a3"]
BETA = ["b1", "b2"]


def run_shard(first, fail=""):
    """(exit status, stdout, [tests run in order])."""
    with tempfile.TemporaryDirectory() as root:
        os.makedirs(os.path.join(root, "bin"))
        with open(os.path.join(root, "bin", "cargo"), "w") as f:
            f.write(FAKE_CARGO)
        os.chmod(os.path.join(root, "bin", "cargo"), 0o755)
        for name, tests in (("alpha", ALPHA), ("beta", BETA)):
            with open(os.path.join(root, name), "w") as f:
                f.write(FAKE_EXE.format(tests=tests))
            os.chmod(os.path.join(root, name), 0o755)
        plan = {"shards": 1, "shard_lists": [], "first": first}
        with open(os.path.join(root, "run.json"), "w") as f:
            json.dump(plan, f)
        log = os.path.join(root, "log")
        open(log, "w").close()
        base = {k: v for k, v in os.environ.items() if not k.startswith("MASON_")}
        env = dict(base, FAKE_ROOT=root, RUN_LOG=log, FAIL=fail,
                   PATH=os.path.join(root, "bin") + os.pathsep + os.environ["PATH"])
        p = subprocess.run(
            [sys.executable, "-I", SCRIPT, "--run-json", os.path.join(root, "run.json"),
             "--shard", "1", "--", "cargo", "test", "--lib"],
            cwd=root, env=env, capture_output=True, text=True)
        with open(log) as f:
            ran = f.read().split()
        return p.returncode, p.stdout, ran


class FirstTest(unittest.TestCase):
    def test_no_first_list_runs_in_listing_order(self):
        rc, _, ran = run_shard([])
        self.assertEqual(rc, 0)
        self.assertEqual(ran, ALPHA + BETA)

    def test_own_reds_run_before_the_others_of_their_executable(self):
        rc, out, ran = run_shard(["a3", "b2"])
        self.assertEqual(rc, 0)
        self.assertEqual(ran, ["a3", "a1", "a2", "b2", "b1"])
        # The printed lines follow the same order.
        printed = re.findall(r"^test (\S+) \.\.\. ok$", out, re.M)
        self.assertEqual(printed, ran)
        # No test runs twice.
        self.assertEqual(len(ran), len(set(ran)))
        self.assertNotIn("stopped at a red", out)

    def test_a_red_in_the_first_list_skips_everything_after_it(self):
        rc, out, ran = run_shard(["a3", "b2"], fail="a3")
        self.assertEqual(rc, 1)
        self.assertEqual(ran, ["a3"])
        self.assertIn("test-shard: stopped at a red from the first list", out)

    def test_a_red_outside_the_first_list_does_not_stop_the_shard(self):
        rc, out, ran = run_shard(["a3"], fail="a1")
        self.assertEqual(rc, 1)
        # a1 fails and is run once more in place (decision 2754): the one repeat.
        self.assertEqual(ran, ["a3", "a1", "a2", "a1", "b1", "b2"])
        self.assertNotIn("stopped at a red", out)

    def test_a_first_name_that_exists_nowhere_changes_nothing(self):
        rc, _, ran = run_shard(["nope"])
        self.assertEqual((rc, ran), (0, ALPHA + BETA))


if __name__ == "__main__":
    unittest.main()
