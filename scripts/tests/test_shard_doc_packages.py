# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py: doc tests run only in the packages of .mason/doc-test-packages.txt (#2894)."""
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "..", "test-shard.py")

# A cargo that records its arguments, answers `metadata`, and lists no doc tests.
FAKE = """#!/bin/sh
echo "$@" >> "$CARGO_LOG"
if [ "$1" = metadata ]; then
  echo '{"packages":[{"name":"mason-pipeline"},{"name":"mason-core"},{"name":"mason-daemon"}]}'
  exit 0
fi
echo "0 tests, 0 benchmarks"
exit 0
"""


def run_shard(listed, command):
    """(exit status, stderr, stdout, the recorded cargo calls); listed None means no file."""
    with tempfile.TemporaryDirectory() as d:
        os.makedirs(os.path.join(d, ".mason"))
        with open(os.path.join(d, ".mason", "run.json"), "w") as f:
            json.dump({"shards": 1, "shard_lists": [[]]}, f)
        if listed is not None:
            with open(os.path.join(d, ".mason", "doc-test-packages.txt"), "w") as f:
                f.write("".join(n + "\n" for n in listed))
        bindir = os.path.join(d, "bin")
        os.makedirs(bindir)
        cargo = os.path.join(bindir, "cargo")
        with open(cargo, "w") as f:
            f.write(FAKE)
        os.chmod(cargo, os.stat(cargo).st_mode | stat.S_IXUSR)
        log = os.path.join(d, "calls")
        env = dict(os.environ, PATH=bindir + os.pathsep + os.environ["PATH"], CARGO_LOG=log, MASON_SHARD="1")
        p = subprocess.run([sys.executable, "-I", SCRIPT, "--"] + command, cwd=d, env=env,
                           capture_output=True, text=True)
        calls = []
        if os.path.exists(log):
            with open(log) as f:
                calls = f.read().splitlines()
        return p.returncode, p.stderr, p.stdout, calls


def doc_calls(calls):
    return [c.split() for c in calls if "--doc" in c.split()]


class DocPackages(unittest.TestCase):
    def test_whole_workspace_listing_names_each_listed_package(self):
        rc, _, _, calls = run_shard(["mason-pipeline", "mason-core"], ["cargo", "test", "--workspace", "--doc"])
        self.assertEqual(rc, 0)
        docs = doc_calls(calls)
        self.assertTrue(docs)
        for c in docs:
            self.assertNotIn("--workspace", c)
            self.assertEqual([c[i + 1] for i, w in enumerate(c) if w == "-p"], ["mason-pipeline", "mason-core"])

    def test_all_flag_is_replaced_too(self):
        _, _, _, calls = run_shard(["mason-pipeline"], ["cargo", "test", "--all", "--doc"])
        self.assertTrue(all("--all" not in c for c in doc_calls(calls)))

    def test_empty_list_runs_no_doc_command(self):
        rc, _, out, calls = run_shard([], ["cargo", "test", "--workspace", "--doc"])
        self.assertEqual(rc, 0)
        self.assertEqual(doc_calls(calls), [])
        self.assertIn("no doc tests", out)

    def test_absent_file_keeps_the_old_command(self):
        rc, _, _, calls = run_shard(None, ["cargo", "test", "--workspace", "--doc"])
        self.assertEqual(rc, 0)
        self.assertEqual(doc_calls(calls)[0], ["test", "--workspace", "--doc", "--", "--list"])
        self.assertFalse(any(c.startswith("metadata") for c in calls))

    def test_unknown_listed_package_exits_naming_it(self):
        rc, err, _, calls = run_shard(["mason-pipeline", "no-such-crate"], ["cargo", "test", "--workspace", "--doc"])
        self.assertNotEqual(rc, 0)
        self.assertIn("no-such-crate", err)
        self.assertEqual(doc_calls(calls), [])

    def test_explicit_packages_are_intersected_with_the_list(self):
        _, _, _, calls = run_shard(["mason-pipeline"],
                                   ["cargo", "test", "-p", "mason-pipeline", "-p", "mason-daemon", "--doc"])
        for c in doc_calls(calls):
            self.assertEqual([c[i + 1] for i, w in enumerate(c) if w == "-p"], ["mason-pipeline"])

    def test_explicit_packages_none_listed_run_nothing(self):
        _, _, _, calls = run_shard(["mason-pipeline"], ["cargo", "test", "-p", "mason-daemon", "--doc"])
        self.assertEqual(doc_calls(calls), [])


if __name__ == "__main__":
    unittest.main()
