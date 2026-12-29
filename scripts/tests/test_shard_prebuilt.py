# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py --emit-manifest / --prebuilt (#2892): tests are built once and shards run the
built executables without calling cargo."""
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "..", "test-shard.py")

FAKE_CARGO = """#!/bin/sh
echo "$@" >> "$FAKE_CARGO_LOG"
if [ "$1" = build ]; then
  mkdir -p "$CARGO_TARGET_DIR/debug"
  while [ $# -gt 0 ]; do [ "$1" = --bin ] && : > "$CARGO_TARGET_DIR/debug/$2"; shift; done
  exit 0
fi
T="$FAKE_TARGET/debug/deps"
mkdir -p "$T"
for n in alpha beta; do
  printf '#!/bin/sh\\nif [ "$1" = "--list" ]; then echo "t_%s_one: test"; echo "t_%s_two: test"; echo; echo "2 tests, 0 benchmarks"; else for a in "$@"; do case "$a" in t_*) echo "test $a ... ok";; esac; done; echo "test result: ok."; fi\\n' $n $n > "$T/$n-1234"
  chmod +x "$T/$n-1234"
  echo '{"reason":"compiler-artifact","profile":{"test":true},"executable":"'"$T/$n-1234"'","manifest_path":"'"$FAKE_PKG"'/Cargo.toml","package_id":"path+file:///x/'$n'#0.1.0","target":{"name":"'$n'","kind":["test"],"src_path":"'"$FAKE_PKG"'/tests/'$n'.rs"}}'
done
printf '#!/bin/sh\\nexit 0\\n' > "$FAKE_TARGET/debug/helper"; chmod +x "$FAKE_TARGET/debug/helper"
echo '{"reason":"compiler-artifact","profile":{"test":false},"executable":"'"$FAKE_TARGET"'/debug/helper","manifest_path":"'"$FAKE_PKG"'/Cargo.toml","package_id":"path+file:///x/h#0.1.0","target":{"name":"helper","kind":["bin"],"src_path":"'"$FAKE_PKG"'/src/main.rs"}}'
"""


class Fixture:
    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory()
        r = self.tmp.name
        self.bindir = os.path.join(r, "bin")
        self.target = os.path.join(r, "target")
        self.pkg = os.path.join(r, "pkg")
        self.log = os.path.join(r, "cargo.log")
        self.out = os.path.join(r, "out")
        for d in (self.bindir, self.pkg):
            os.makedirs(d)
        with open(os.path.join(self.bindir, "cargo"), "w") as f:
            f.write(FAKE_CARGO)
        os.chmod(os.path.join(self.bindir, "cargo"), 0o755)
        open(self.log, "w").close()
        self.run_json = os.path.join(r, "run.json")
        with open(self.run_json, "w") as f:
            json.dump({"shards": 2, "shard_lists": [["t_alpha_one", "t_beta_one"], ["t_alpha_two", "t_beta_two"]]}, f)

    def env(self):
        e = dict(os.environ)
        e.update(PATH=self.bindir + os.pathsep + e["PATH"], FAKE_CARGO_LOG=self.log,
                 FAKE_TARGET=self.target, FAKE_PKG=self.pkg, CARGO_TARGET_DIR=self.target)
        e.pop("MASON_PREBUILT", None)
        e.pop("MASON_EMIT_MANIFEST", None)
        return e

    def sh(self, *args):
        # `--lib` selects targets: no doc tests, so cargo is not asked for them.
        return subprocess.run([sys.executable, "-I", SCRIPT, "--run-json", self.run_json, *args,
                               "--", "cargo", "test", "--lib"],
                              capture_output=True, text=True, env=self.env(), cwd=self.tmp.name)

    def cargo_calls(self):
        with open(self.log) as f:
            return f.read().splitlines()


class PrebuiltTest(unittest.TestCase):
    def test_emit_names_both_executables_and_calls_cargo_once(self):
        fx = Fixture()
        r = fx.sh("--emit-manifest", fx.out)
        self.assertEqual(r.returncode, 0, r.stderr)
        man = json.load(open(os.path.join(fx.out, "manifest.json")))
        self.assertEqual(sorted(i["name"] for i in man["items"]), ["alpha", "beta"])
        self.assertEqual(man["helpers"], ["debug/helper"])
        for i in man["items"]:
            self.assertTrue(os.path.isfile(os.path.join(fx.out, i["exe"])))
        self.assertTrue(os.access(os.path.join(fx.out, "debug/helper"), os.X_OK))
        self.assertEqual(len(fx.cargo_calls()), 1)

    def test_prebuilt_runs_only_the_shards_share_and_never_calls_cargo(self):
        fx = Fixture()
        self.assertEqual(fx.sh("--emit-manifest", fx.out).returncode, 0)
        open(fx.log, "w").close()
        r = fx.sh("--prebuilt", fx.out, "--shard", "2")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("test t_alpha_two ... ok", r.stdout)
        self.assertIn("test t_beta_two ... ok", r.stdout)
        self.assertNotIn("t_alpha_one ... ok", r.stdout)
        self.assertNotIn("t_beta_one ... ok", r.stdout)
        self.assertEqual(fx.cargo_calls(), [])

    def test_missing_executable_fails_naming_it_and_does_not_rebuild(self):
        fx = Fixture()
        self.assertEqual(fx.sh("--emit-manifest", fx.out).returncode, 0)
        man = json.load(open(os.path.join(fx.out, "manifest.json")))
        gone = os.path.join(fx.out, man["items"][0]["exe"])
        os.remove(gone)
        open(fx.log, "w").close()
        r = fx.sh("--prebuilt", fx.out, "--shard", "1")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn(gone, r.stderr)
        self.assertEqual(fx.cargo_calls(), [])

    def _run_in_another_slot(self, fx, *select):
        """Run shard 2 from fx.out with a target directory other than the one it was built in."""
        other = os.path.join(fx.tmp.name, "slot-2")
        e = fx.env()
        e.update(FAKE_TARGET=other, CARGO_TARGET_DIR=other,
                 MASON_GATES=os.path.join(HERE, "..", ".."))
        r = subprocess.run([sys.executable, "-I", SCRIPT, "--run-json", fx.run_json, "--prebuilt", fx.out,
                            "--shard", "2", "--", "cargo", "test", *select, "--lib"],
                           capture_output=True, text=True, env=e, cwd=fx.tmp.name)
        return r, other

    def test_a_shard_in_another_slot_builds_there_and_leaves_the_build_slot_alone(self):
        fx = Fixture()
        self.assertEqual(fx.sh("--emit-manifest", fx.out).returncode, 0)
        shutil.rmtree(fx.target)
        open(fx.log, "w").close()
        r, _ = self._run_in_another_slot(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("building here instead", r.stdout)
        self.assertIn("test t_alpha_two ... ok", r.stdout)
        self.assertIn("test t_beta_two ... ok", r.stdout)
        self.assertEqual(len(fx.cargo_calls()), 1)
        self.assertFalse(os.path.exists(fx.target))

    def test_a_shard_in_another_slot_builds_the_helpers_there(self):
        fx = Fixture()
        self.assertEqual(fx.sh("--emit-manifest", fx.out).returncode, 0)
        subprocess.run(["git", "init", "-q", fx.tmp.name], check=True)
        r, other = self._run_in_another_slot(fx, "-p", "mason-daemon")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        for name in self._load().helper_names():
            self.assertTrue(os.path.isfile(os.path.join(other, "debug", name)), name)

    def _load(self):
        spec = importlib.util.spec_from_file_location("test_shard", SCRIPT)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        return mod

    def test_emit_records_the_target_root(self):
        fx = Fixture()
        self.assertEqual(fx.sh("--emit-manifest", fx.out).returncode, 0)
        man = json.load(open(os.path.join(fx.out, "manifest.json")))
        self.assertEqual(man["root"], fx.target)

    def test_load_places_files_at_their_original_absolute_paths(self):
        fx = Fixture()
        self.assertEqual(fx.sh("--emit-manifest", fx.out).returncode, 0)
        # The shard runner: the build job's target directory is empty, the artifact is elsewhere.
        shutil.rmtree(fx.target)
        mod = self._load()
        items, _ = mod.load_prebuilt(fx.out, own=fx.target)
        helper = os.path.join(fx.target, "debug", "helper")
        self.assertTrue(os.access(helper, os.X_OK))
        for i in items:
            orig = os.path.join(fx.target, os.path.relpath(i["exe"], fx.out))
            self.assertTrue(os.access(orig, os.X_OK), orig)
        # A test executable that names a helper by absolute path (as env!("CARGO_BIN_EXE_x") does).
        probe = os.path.join(fx.target, "debug", "deps", "probe-1")
        with open(probe, "w") as f:
            f.write("#!/bin/sh\nexec %s\n" % helper)
        os.chmod(probe, 0o755)
        self.assertEqual(subprocess.run([probe]).returncode, 0)

    def test_load_refuses_a_target_root_that_is_not_its_own(self):
        fx = Fixture()
        self.assertEqual(fx.sh("--emit-manifest", fx.out).returncode, 0)
        other = os.path.join(fx.tmp.name, "elsewhere")
        mod = self._load()
        with self.assertRaises(SystemExit) as cm:
            mod.load_prebuilt(fx.out, own=other)
        self.assertIn("refusing to place files outside", str(cm.exception))
        self.assertFalse(os.path.exists(other))


if __name__ == "__main__":
    unittest.main()
