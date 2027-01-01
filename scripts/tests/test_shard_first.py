# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py: the names of `first` in run.json run before the others in each executable, a red
there stops the shard, and no test runs twice (decision 2752). The names of `first_lines` run
before all others, across the executables, and a red there stops nothing (decision 4737)."""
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


def run_lines(lines, fail="", tail=()):
    """(exit status, stdout, [tests run in order], the report or None) with `lines` as the first
    list, in the file MASON_RUN_JSON names."""
    with tempfile.TemporaryDirectory() as root:
        os.makedirs(os.path.join(root, "bin"))
        with open(os.path.join(root, "bin", "cargo"), "w") as f:
            f.write(FAKE_CARGO)
        os.chmod(os.path.join(root, "bin", "cargo"), 0o755)
        for name, tests in (("alpha", ALPHA), ("beta", BETA)):
            with open(os.path.join(root, name), "w") as f:
                f.write(FAKE_EXE.format(tests=tests))
            os.chmod(os.path.join(root, name), 0o755)
        report = os.path.join(root, "report.json")
        with open(os.path.join(root, "list.json"), "w") as f:
            json.dump({"first_lines": lines, "first_report": report}, f)
        log = os.path.join(root, "log")
        open(log, "w").close()
        base = {k: v for k, v in os.environ.items() if not k.startswith("MASON_")}
        env = dict(base, FAKE_ROOT=root, RUN_LOG=log, FAIL=fail,
                   MASON_RUN_JSON=os.path.join(root, "list.json"),
                   PATH=os.path.join(root, "bin") + os.pathsep + os.environ["PATH"])
        p = subprocess.run(
            [sys.executable, "-I", SCRIPT, "--shard", "1", "--", "cargo", "test", "--lib", *tail],
            cwd=root, env=env, capture_output=True, text=True)
        with open(log) as f:
            ran = f.read().split()
        said = None
        if os.path.exists(report):
            with open(report) as f:
                said = json.load(f)
        return p.returncode, p.stdout, ran, said


# A `cargo` with nextest: it logs each `nextest run` and reports the tests of the first list on
# the run that picks them, `a3` red, and one other test on the next.
FAKE_NEXTEST = """#!/usr/bin/env python3
import os, sys
if sys.argv[1:3] == ["nextest", "--version"]:
    sys.exit(0)
with open(os.environ["RUN_LOG"], "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\\n")
first = not any("not (" in a for a in sys.argv)
if first:
    print("        FAIL [   0.100s] pkg a3")
    print("        PASS [   0.100s] pkg::beta b2")
    sys.exit(100)
print("        PASS [   0.100s] pkg a1")
"""


class FirstListTest(unittest.TestCase):
    LINES = ["-p pkg --lib -- a3 b2"]

    def test_the_first_list_runs_before_the_others_across_the_executables(self):
        rc, out, ran, said = run_lines(self.LINES)
        self.assertEqual(rc, 0)
        self.assertEqual(ran, ["a3", "b2", "a1", "a2", "b1"])
        self.assertEqual(said, {"done": True, "passed": ["a3", "b2"], "failed": [], "missing": []})
        self.assertIn("5 listed tests", out)

    def test_a_red_in_the_first_list_stops_nothing(self):
        rc, out, ran, said = run_lines(self.LINES, fail="a3")
        self.assertEqual(rc, 1)
        # a3 is run once more in place (decision 2754); nothing else twice.
        self.assertEqual(ran, ["a3", "a3", "b2", "a1", "a2", "b1"])
        self.assertEqual((said["passed"], said["failed"]), (["b2"], ["a3"]))
        self.assertNotIn("stopped at a red", out)

    def test_a_name_no_test_answers_is_missing_and_a_rerun_takes_no_list(self):
        rc, _, _, said = run_lines(["-p pkg --lib -- a3 nope", "-p other --lib", "--odd"])
        self.assertEqual(rc, 0)
        self.assertEqual(said["passed"], ["a3"])
        self.assertEqual(said["missing"], ["--odd", "-p pkg --lib -- a3 nope: nope", "-p other --lib: "])
        rc, _, ran, said = run_lines(self.LINES, tail=("--", "--exact", "a1"))
        self.assertEqual((rc, ran, said), (0, ["a1"], None))

    def test_nextest_runs_the_first_list_and_then_the_rest_without_it(self):
        with tempfile.TemporaryDirectory() as root:
            os.makedirs(os.path.join(root, "bin"))
            with open(os.path.join(root, "bin", "cargo"), "w") as f:
                f.write(FAKE_NEXTEST)
            os.chmod(os.path.join(root, "bin", "cargo"), 0o755)
            report = os.path.join(root, "report.json")
            with open(os.path.join(root, "list.json"), "w") as f:
                json.dump({"first_lines": ["-p pkg --lib --test beta -- a3 b2"],
                           "first_report": report}, f)
            log = os.path.join(root, "log")
            base = {k: v for k, v in os.environ.items() if not k.startswith("MASON_")}
            env = dict(base, RUN_LOG=log, MASON_RUN_JSON=os.path.join(root, "list.json"),
                       MASON_TEST_ENGINE="nextest",
                       PATH=os.path.join(root, "bin") + os.pathsep + os.environ["PATH"])
            p = subprocess.run(
                [sys.executable, "-I", SCRIPT, "--", "cargo", "test", "-p", "pkg", "--lib"],
                cwd=root, env=env, capture_output=True, text=True)
            with open(log) as f:
                calls = f.read().splitlines()
            with open(report) as f:
                said = json.load(f)
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
        runs = [c for c in calls if c.startswith("nextest run")]
        self.assertEqual(len(runs), 2, calls)
        self.assertIn("(package(=pkg) & (kind(lib) | binary(=beta)) & (test(a3) | test(b2)))", runs[0])
        self.assertIn("--test beta", runs[0])
        self.assertIn("not ((package(=pkg) & kind(lib) & (test(=a3)))", runs[1])
        self.assertIn("(package(=pkg) & binary(=beta) & (test(=b2)))", runs[1])
        self.assertEqual((said["passed"], said["failed"], said["missing"]), (["b2"], ["a3"], []))
        self.assertIn("test a1 ... ok", p.stdout)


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
