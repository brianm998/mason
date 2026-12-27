# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py with several cargo commands in one call (decision 2924): the executables of every
group are listed once, a test two groups pick runs once, each shard takes its share of the union,
and a group's name filter stays its own."""
import json
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "..", "test-shard.py")

# A fake cargo: `-p a` builds executable `a_it`, `-p b` builds `b_it`, `-p both` builds both; each
# executable has tests <exe>_one .. <exe>_three. A line in the log per cargo call.
FAKE_CARGO = """#!/bin/sh
echo "$@" >> "$FAKE_CARGO_LOG"
T="$FAKE_TARGET/debug/deps"
mkdir -p "$T"
want=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-p" ]; then
    case "$a" in a) want="$want a";; b) want="$want b";; both) want="$want a b";; esac
  fi
  prev="$a"
done
for n in $want; do
  printf '#!/bin/sh\\nif [ "$1" = "--list" ]; then echo "t_%s_one: test"; echo "t_%s_two: test"; echo "t_%s_three: test"; echo; echo "3 tests, 0 benchmarks"; else for a in "$@"; do case "$a" in t_*) echo "test $a ... ok";; esac; done; echo "test result: ok."; fi\\n' $n $n $n > "$T/$n-1234"
  chmod +x "$T/$n-1234"
  echo '{"reason":"compiler-artifact","profile":{"test":true},"executable":"'"$T/$n-1234"'","manifest_path":"'"$FAKE_PKG"'/Cargo.toml","package_id":"path+file:///x/'$n'#0.1.0","target":{"name":"'$n'","kind":["test"],"src_path":"'"$FAKE_PKG"'/tests/'$n'.rs"}}'
done
"""

ALL = ["t_a_one", "t_a_two", "t_a_three", "t_b_one", "t_b_two", "t_b_three"]


class Fixture:
    def __init__(self, lists=None, shards=2):
        self.tmp = tempfile.TemporaryDirectory()
        r = self.tmp.name
        self.bindir = os.path.join(r, "bin")
        self.target = os.path.join(r, "target")
        self.pkg = os.path.join(r, "pkg")
        self.log = os.path.join(r, "cargo.log")
        for d in (self.bindir, self.pkg):
            os.makedirs(d)
        with open(os.path.join(self.bindir, "cargo"), "w") as f:
            f.write(FAKE_CARGO)
        os.chmod(os.path.join(self.bindir, "cargo"), 0o755)
        open(self.log, "w").close()
        self.run_json = os.path.join(r, "run.json")
        with open(self.run_json, "w") as f:
            json.dump({"shards": shards, "shard_lists": lists or []}, f)

    def env(self):
        e = dict(os.environ)
        e.update(PATH=self.bindir + os.pathsep + e["PATH"], FAKE_CARGO_LOG=self.log,
                 FAKE_TARGET=self.target, FAKE_PKG=self.pkg, CARGO_TARGET_DIR=self.target)
        e.pop("MASON_PREBUILT", None)
        e.pop("MASON_EMIT_MANIFEST", None)
        return e

    def sh(self, shard, *cargo):
        return subprocess.run([sys.executable, "-I", SCRIPT, "--run-json", self.run_json,
                               "--shard", str(shard), "--", *cargo],
                              capture_output=True, text=True, env=self.env(), cwd=self.tmp.name)

    def cargo_calls(self):
        with open(self.log) as f:
            return f.read().splitlines()


def ran(out):
    return sorted(l.split()[1] for l in out.splitlines() if l.startswith("test t_") and l.endswith("ok"))


def two(*extra_a, extra_b=()):
    """`cargo test -p a --lib [a's words] +++ cargo test -p b --lib [b's words]`"""
    return ["cargo", "test", "-p", "a", "--lib", *extra_a, "+++", "cargo", "test", "-p", "b", "--lib", *extra_b]


class GroupsTest(unittest.TestCase):
    def test_shards_together_run_the_union_once_each(self):
        fx = Fixture()
        got = []
        for k in (1, 2):
            r = fx.sh(k, *two())
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            got += ran(r.stdout)
        self.assertEqual(sorted(got), sorted(ALL))

    def test_a_test_two_groups_pick_runs_once(self):
        fx = Fixture()
        got = []
        for k in (1, 2):
            r = fx.sh(k, "cargo", "test", "-p", "both", "--lib", "+++", "cargo", "test", "-p", "a", "--lib")
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            got += ran(r.stdout)
        self.assertEqual(sorted(got), sorted(ALL))
        self.assertEqual(len(got), len(set(got)))

    def test_the_executable_of_two_groups_is_listed_and_run_once_per_shard(self):
        fx = Fixture()
        r = fx.sh(1, "cargo", "test", "-p", "a", "--lib", "+++", "cargo", "test", "-p", "a", "--lib")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(r.stdout.count("     Running"), 1, r.stdout)
        self.assertIn("1 executables", r.stdout)

    def test_the_share_is_the_one_the_lists_give(self):
        lists = [["t_a_one", "t_b_one", "t_b_two"], ["t_a_two", "t_a_three", "t_b_three"]]
        fx = Fixture(lists)
        one, two_ = fx.sh(1, *two()), fx.sh(2, *two())
        self.assertEqual(ran(one.stdout), ["t_a_one", "t_b_one", "t_b_two"])
        self.assertEqual(ran(two_.stdout), ["t_a_three", "t_a_two", "t_b_three"])

    def test_a_groups_name_filter_stays_its_own(self):
        # `a` is picked by name (t_a_two only, libtest filter); `b` whole.
        fx = Fixture(shards=1)
        r = fx.sh(1, "cargo", "test", "-p", "a", "--lib", "--", "t_a_two", "+++", "cargo", "test", "-p", "b", "--lib")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(ran(r.stdout), sorted(["t_a_two", "t_b_one", "t_b_two", "t_b_three"]))
        self.assertIn("0 unmatched names", r.stdout)

    def test_a_whole_group_beats_a_filter_on_the_same_executable(self):
        fx = Fixture(shards=1)
        r = fx.sh(1, "cargo", "test", "-p", "a", "--lib", "--", "t_a_two", "+++", "cargo", "test", "-p", "a", "--lib")
        self.assertEqual(ran(r.stdout), sorted(["t_a_one", "t_a_two", "t_a_three"]))

    def test_a_filter_that_matches_nothing_is_named(self):
        fx = Fixture(shards=1)
        r = fx.sh(1, "cargo", "test", "-p", "a", "--lib", "--", "t_nothing", "+++", "cargo", "test", "-p", "b", "--lib")
        self.assertIn("name matched no test: t_nothing", r.stdout)
        self.assertEqual(ran(r.stdout), sorted(["t_b_one", "t_b_two", "t_b_three"]))

    def test_one_group_is_what_it_was(self):
        fx = Fixture(shards=1)
        r = fx.sh(1, "cargo", "test", "-p", "a", "--lib")
        self.assertEqual(ran(r.stdout), sorted(["t_a_one", "t_a_two", "t_a_three"]))
        self.assertEqual(len(fx.cargo_calls()), 1)

    def test_emit_manifest_holds_every_groups_executables_and_prebuilt_runs_them(self):
        fx = Fixture(shards=1)
        out = os.path.join(fx.tmp.name, "out")
        r = subprocess.run([sys.executable, "-I", SCRIPT, "--run-json", fx.run_json,
                            "--emit-manifest", out, "--", *two()],
                           capture_output=True, text=True, env=fx.env(), cwd=fx.tmp.name)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        man = json.load(open(os.path.join(out, "manifest.json")))
        self.assertEqual(sorted(i["name"] for i in man["items"]), ["a", "b"])
        open(fx.log, "w").close()
        r = subprocess.run([sys.executable, "-I", SCRIPT, "--run-json", fx.run_json, "--shard", "1",
                            "--prebuilt", out, "--", *two()],
                           capture_output=True, text=True, env=fx.env(), cwd=fx.tmp.name)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(ran(r.stdout), sorted(ALL))
        self.assertEqual(fx.cargo_calls(), [])

    def test_the_names_test_groups_leave_out_run_nowhere_and_are_no_credit(self):
        fx = Fixture(shards=1)
        with open(fx.run_json, "w") as f:
            json.dump({"shards": 1, "leave": ["t_a_two", "t_b_one"]}, f)
        r = fx.sh(1, *two())
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(ran(r.stdout), sorted(set(ALL) - {"t_a_two", "t_b_one"}))
        self.assertIn("2 test(s) left out by test groups", r.stdout)
        self.assertNotIn("credited", r.stdout)


if __name__ == "__main__":
    unittest.main()
