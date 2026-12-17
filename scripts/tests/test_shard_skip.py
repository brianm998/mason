# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py: the names of `skip` in run.json (tests the daemon knows are green on this tree)
are left out of every shard, and each other test runs exactly once (decision 2864)."""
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


def run_shard(skip, shard, shards):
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
        plan = {"shards": shards, "shard_lists": [], "skip": skip}
        with open(os.path.join(root, "run.json"), "w") as f:
            json.dump(plan, f)
        log = os.path.join(root, "log")
        open(log, "w").close()
        base = {k: v for k, v in os.environ.items() if not k.startswith("MASON_")}
        env = dict(base, FAKE_ROOT=root, RUN_LOG=log, FAIL="",
                   PATH=os.path.join(root, "bin") + os.pathsep + os.environ["PATH"])
        p = subprocess.run(
            [sys.executable, "-I", SCRIPT, "--run-json", os.path.join(root, "run.json"),
             "--shard", str(shard), "--shards", str(shards), "--", "cargo", "test", "--lib"],
            cwd=root, env=env, capture_output=True, text=True)
        with open(log) as f:
            ran = f.read().split()
        return p.returncode, p.stdout, ran


def all_shards(skip, shards):
    ran, out = [], ""
    for k in range(1, shards + 1):
        rc, o, r = run_shard(skip, k, shards)
        assert rc == 0, o
        ran += r
        out += o
    return ran, out


class SkipTest(unittest.TestCase):
    def test_no_skip_list_runs_everything_once(self):
        ran, out = all_shards([], 2)
        self.assertEqual(sorted(ran), sorted(ALPHA + BETA))
        self.assertNotIn("credited", out)

    def test_credited_tests_run_on_no_shard_and_the_rest_exactly_once(self):
        skip = ["a2", "b1"]
        ran, out = all_shards(skip, 2)
        self.assertEqual(sorted(ran), ["a1", "a3", "b2"])
        counted = sum(int(n) for n in re.findall(r"(\d+) credited test\(s\) not run", out))
        self.assertEqual(counted, 2)

    def test_a_binary_whose_share_is_empty_is_not_run(self):
        rc, out, ran = run_shard(BETA, 1, 1)
        self.assertEqual(rc, 0)
        self.assertEqual(ran, ALPHA)
        self.assertEqual(out.count("Running"), 1)
        self.assertIn("test-shard: 2 credited test(s) not run", out)

    def test_a_skip_name_that_exists_nowhere_changes_nothing(self):
        rc, out, ran = run_shard(["nope"], 1, 1)
        self.assertEqual((rc, sorted(ran)), (0, sorted(ALPHA + BETA)))
        self.assertNotIn("credited", out)


if __name__ == "__main__":
    unittest.main()
