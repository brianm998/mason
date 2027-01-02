# SPDX-License-Identifier: GPL-3.0-or-later
"""Run one shard of a cargo workspace's tests (#701, decision 0722).

    python3 -I scripts/test-shard.py [--run-json F] [--shard K] [--shards N] -- <cargo test command>

MASON splits a suite across several GitHub runners. The daemon writes each shard's tests into
`.mason/run.json` (`shards`, `shard_lists`: one list of test names per shard, shard 1 first) and each
runner sets MASON_SHARD (1-based). This builds the tests with `<cargo test ...> --no-run`, lists
each test executable's tests (`<exe> --list`), keeps the ones that belong to this shard and runs
them with `--exact`. libtest's lines are printed unchanged, under cargo's own
`     Running <src> (<exe>)` line, so the suite's regex parser reads them as it does for one run.

MASON_TEST_ENGINE=nextest hands the whole command to scripts/nextest-run.py (cargo-nextest, a hash
partition, per-test timeouts); everything below is the libtest engine, kept as the fallback.

A test belongs to the shard whose list names it. A test in no list (new since the times were
recorded) belongs to shard `fnv1a64(name) % shards + 1`, so every test runs on exactly one shard.
An executable whose `--list` succeeds in another format (`harness = false`) runs whole, on the shard
its target name hashes to. A `--list` that fails is tried once more; when it fails again the shard
ends with an error naming the executable, so no share of its tests is dropped in silence. Doc tests are listed and split the same way, with `cargo test --doc`; a command
that selects targets (`--test x`, `--lib`) runs none, and `--doc` runs only them. Doc tests run only
in the packages listed in `.mason/doc-test-packages.txt` (one name per line, `#` comments): a
whole-workspace run gets `-p <name>` for each, an explicit `-p` set is cut down to the listed ones,
an empty list runs no doc tests and an absent file keeps the old whole-workspace doc run.

`skip` in `.mason/run.json` lists tests the daemon already knows are green on this tree: they are left
out of every shard's share (a binary whose share is then empty is skipped) and the shard prints
`test-shard: N credited test(s) not run`.

`first` in `.mason/run.json` lists the task's own reds. For each executable, a shard first runs the
names of `first` that are in its share (one invocation, `--exact`); when that fails it stops: no
other executable and no doc test runs, `test-shard: stopped at a red from the first list` is printed
and the exit status is 1. Names a shard does not own run on their own shard. With no `first`, the
order is the listing's.

`first_lines` and `first_report`, in the file MASON_RUN_JSON names (s4984, decision 4737), give the
regression set: its lines, as `.mason/regression-tests.txt` has them. Their tests run before all
others, across every executable, built with the lines' own `-p` and target selection. A red there
does not stop the rest, and no test run there runs again. `first_report` is written when the script
starts (`"done": false`) and again once the set has run, with the names that passed and failed and
the parts of the lines that no test ran for. A rerun by exact name and a split run ignore both keys.

Several cargo commands (a narrowed pick of several test targets, decision 2924) come as one
invocation, the commands in a row with a `+++` word between them. The executables of all of them
are listed once each, the tests each command picks (its own name filters included) are united, and
a test two commands pick runs once, on the shard the lists give it. So the shards share the union
as they share a whole run.

The exit status is 0 only when every executable run passed. Leading NAME=value words of the cargo
command are set in the environment of everything this runs. Each executable runs in its package's
directory with CARGO_MANIFEST_DIR set, as cargo does; RUSTC_BOOTSTRAP=1 is set for it when the
libtest arguments contain `unstable-options` (the suite's `--report-time`).
"""

import argparse
import json
import os
import re
import signal
import subprocess
import sys

# `cargo test` flags that take a value in the next argument.
VALUE_FLAGS = {
    "-p", "--package", "--exclude", "--target-dir", "--manifest-path", "--features", "-F",
    "--test", "--bin", "--example", "--bench", "-j", "--jobs", "--target", "--profile",
    "--message-format", "--color", "--config", "-Z", "--lockfile-path", "--timings",
}

# `cargo test` flags that pick targets. Cargo refuses `--doc` beside any of them.
TARGET_FLAGS = {
    "--lib", "--bins", "--bin", "--tests", "--test", "--benches", "--bench", "--examples",
    "--example", "--all-targets",
}

LISTED = re.compile(r"^(.*): (test|benchmark)$")


def fnv1a(name):
    h = 0xCBF29CE484222325
    for b in name.encode("utf-8"):
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def shard_of(lists, name, shards):
    """1-based shard of a test: the list that names it, else its hash's."""
    for i, names in enumerate(lists):
        if name in names:
            return i + 1
    return fnv1a(name) % shards + 1


def split_cargo(argv):
    """(env, cargo flags, name filters, libtest args) from the words after our own `--`."""
    env = {}
    while argv and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", argv[0]):
        k, v = argv[0].split("=", 1)
        env[k] = v
        argv = argv[1:]
    if "test" not in argv:
        raise SystemExit("test-shard: the command must be a `cargo test` command")
    at = argv.index("test")
    flags, filters, libtest = list(argv[: at + 1]), [], []
    i = at + 1
    while i < len(argv):
        a = argv[i]
        if a == "--":
            libtest = argv[i + 1:]
            break
        if a in VALUE_FLAGS and i + 1 < len(argv):
            flags += [a, argv[i + 1]]
            i += 2
            continue
        if a == "--no-run":
            pass
        elif a.startswith("-"):
            flags.append(a)
        else:
            filters.append(a)
        i += 1
    return env, flags, filters, libtest


# libtest flags that take their value in the next word.
LIBTEST_VALUE_FLAGS = {"-Z", "--test-threads", "--skip", "--format", "--color", "--logfile",
                       "--shuffle-seed"}
# Flags that take a value only when it is given as a separate word from this set.
LIBTEST_OPTIONAL_VALUES = {"--report-time": {"plain", "colored"}, "--ensure-time": {"plain", "colored"}}


def split_libtest(words):
    """(flags, name filters, exact) from the libtest words. Flags stay as received, a flag's
    separate value stays with it; `--exact` is removed from the flags and reported."""
    flags, names, exact = [], [], False
    i = 0
    while i < len(words):
        a = words[i]
        if a == "--exact":
            exact = True
        elif a in LIBTEST_VALUE_FLAGS and i + 1 < len(words):
            flags += [a, words[i + 1]]
            i += 1
        elif a in LIBTEST_OPTIONAL_VALUES and i + 1 < len(words) and words[i + 1] in LIBTEST_OPTIONAL_VALUES[a]:
            flags += [a, words[i + 1]]
            i += 1
        elif a.startswith("-"):
            flags.append(a)
        else:
            names.append(a)
        i += 1
    return flags, names, exact


def name_matches(name, wanted, exact):
    return any((name == w) if exact else (w in name) for w in wanted)


def list_executables(flags, root, env, helpers=None):
    """Build the tests and return [{name, src, exe, dir, pkg}] from cargo's JSON messages. With a
    list as `helpers`, the non-test executables cargo built (the binaries tests run) go in it."""
    cmd = flags + ["--no-run", "--message-format=json-render-diagnostics"]
    p = subprocess.Popen(cmd, cwd=root, env=env, stdout=subprocess.PIPE, stderr=sys.stderr, text=True)
    found, seen = [], set()
    for line in p.stdout:
        try:
            m = json.loads(line)
        except ValueError:
            sys.stdout.write(line)
            continue
        if m.get("reason") == "compiler-message":
            rendered = m.get("message", {}).get("rendered")
            if rendered:
                sys.stderr.write(rendered)
            continue
        if m.get("reason") != "compiler-artifact":
            continue
        if not m.get("executable"):
            continue
        if not m.get("profile", {}).get("test"):
            if helpers is not None and m["executable"] not in helpers:
                helpers.append(m["executable"])
            continue
        exe = m["executable"]
        if exe in seen:
            continue
        seen.add(exe)
        target = m["target"]
        pkg_dir = os.path.dirname(m["manifest_path"])
        try:
            src = os.path.relpath(target["src_path"], pkg_dir)
        except ValueError:
            src = target["src_path"]
        if any(k in ("lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro", "bin")
               for k in target.get("kind", [])):
            src = "unittests " + src
        pkg = m.get("package_id", "").split("#")[-1].split("@")[0].split("/")[-1].split(" ")[0]
        kinds = target.get("kind", [])
        kind = "test" if "test" in kinds else "bin" if "bin" in kinds else "lib"
        found.append({"name": target["name"], "src": src, "exe": exe, "dir": pkg_dir, "pkg": pkg,
                      "kind": kind})
    rc = p.wait()
    if rc != 0:
        raise SystemExit(f"test-shard: `{' '.join(cmd)}` failed with status {rc}")
    return found


def target_root(path):
    """The cargo target directory a built file is under (the parent of `debug`/`release`), or
    its own directory when it is not under a `deps` directory."""
    d = os.path.dirname(path)
    if os.path.basename(d) == "deps":
        return os.path.dirname(os.path.dirname(d))
    return os.path.dirname(d)


def helper_names(path=None):
    """The helper binaries the tests start: the second column of scripts/lib/test-helpers.txt, the list
    scripts/build-test-helpers.sh builds from."""
    path = path or os.path.join(os.path.dirname(os.path.abspath(__file__)), "lib", "test-helpers.txt")
    names = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            w = line.split()
            if len(w) >= 2 and not w[0].startswith("#"):
                names.append(w[1])
    return names


def needs_helpers(groups):
    """True when a group selects the workspace, `mason-daemon` or `mason-adapters`: the packages
    whose tests call `bin()` (the rule of scripts/build-test-helpers.sh)."""
    for g in groups:
        fl = g["flags"]
        for k, a in enumerate(fl):
            if a == "--workspace":
                return True
            v = None
            if a in ("-p", "--package") and k + 1 < len(fl):
                v = fl[k + 1]
            elif a.startswith("-p=") or a.startswith("--package="):
                v = a.split("=", 1)[1]
            if v in ("mason-daemon", "mason-adapters"):
                return True
    return False


def pack_helpers(groups, items, helpers):
    """A pick that built no `mason-adapters` binaries still needs them in the pack (#3327): build
    every helper with scripts/build-test-helpers.sh, add the executables to `helpers`, and exit
    non-zero naming any that is still missing."""
    if not items or not needs_helpers(groups):
        return
    script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "build-test-helpers.sh")
    flags = [f for g in groups for f in g["flags"]]
    env = dict(groups[0]["env"])
    for k, a in enumerate(flags):
        # The tests were built into this directory; a nested cargo ignores the flag, so say it.
        if a == "--target-dir" and k + 1 < len(flags):
            env["CARGO_TARGET_DIR"] = flags[k + 1]
        elif a.startswith("--target-dir="):
            env["CARGO_TARGET_DIR"] = a.split("=", 1)[1]
    rc = subprocess.run(["bash", script] + flags, env=env).returncode
    if rc != 0:
        raise SystemExit(f"test-shard: scripts/build-test-helpers.sh failed ({rc})")
    bins = os.path.dirname(os.path.dirname(items[0]["exe"]))
    missing = []
    for n in helper_names():
        p = os.path.join(bins, n)
        if os.path.isfile(p):
            if p not in helpers:
                helpers.append(p)
        else:
            missing.append(n)
    if missing:
        raise SystemExit("test-shard: the pack lacks the helper binaries " + ", ".join(missing)
                         + f" (looked in {bins}); the tests that start them would all fail")


def emit_manifest(items, helpers, out):
    """Copy the test executables and helper binaries to the same paths under `out` (relative to the
    target directory) and write out/manifest.json. Returns the manifest."""
    import shutil
    files = [i["exe"] for i in items] + list(helpers)
    if not files:
        raise SystemExit("test-shard: no test executable found")
    root = target_root(items[0]["exe"] if items else helpers[0])
    rel = lambda p: os.path.relpath(p, root)
    os.makedirs(out, exist_ok=True)
    for f in files:
        dst = os.path.join(out, rel(f))
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        shutil.copy2(f, dst)
    bins_dir = rel(os.path.dirname(os.path.dirname(items[0]["exe"]))) if items else "."
    man = {"root": root, "bins": bins_dir,
           "items": [dict(i, exe=rel(i["exe"])) for i in items],
           "helpers": [rel(h) for h in helpers]}
    with open(os.path.join(out, "manifest.json"), "w", encoding="utf-8") as f:
        json.dump(man, f, indent=1)
    return man


def own_target_root(root=None):
    """The target directory this process builds into: CARGO_TARGET_DIR, else the suite's
    `$HOME/.cache/mason-target/<checkout dir>` (scripts/lib-target-dir.sh)."""
    t = os.environ.get("CARGO_TARGET_DIR")
    if t:
        return t
    return os.path.join(os.path.expanduser("~"), ".cache", "mason-target", os.path.basename(root or os.getcwd()))


def same_dir(a, b):
    """The same path, or the same directory once links are resolved."""
    return os.path.abspath(a) == os.path.abspath(b) or os.path.realpath(a) == os.path.realpath(b)


def foreign_root(d, own=None):
    """The target directory the pack in `d` was built in, when it is not this run's own; None when
    it is, or when the manifest cannot be read (load_prebuilt then says why)."""
    try:
        with open(os.path.join(d, "manifest.json"), encoding="utf-8") as f:
            root = json.load(f).get("root")
    except (OSError, ValueError):
        return None
    return root if root and not same_dir(root, own or own_target_root()) else None


def place_at_original_paths(d, man, own=None):
    """Tests bake absolute paths at compile time (`env!("CARGO_BIN_EXE_<name>")`, the build
    checkout's target directory), so put every file the manifest names at `<recorded root>/<rel>`
    too. The recorded root must be this process's own target directory (same path, or the same
    directory once links are resolved): a file is never placed anywhere else."""
    import shutil
    root = man.get("root")
    if not root:
        return
    own = own or own_target_root()
    if not same_dir(root, own):
        raise SystemExit(f"test-shard: the prebuilt tests were built in {root}, but this run's target "
                         f"directory is {own}; refusing to place files outside it")
    rels = [i["exe"] for i in man.get("items", [])] + list(man.get("helpers", []))
    for rel in rels:
        src, dst = os.path.join(d, rel), os.path.join(root, rel)
        if os.path.lexists(dst) and os.path.samefile(src, dst):
            continue
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        if os.path.lexists(dst):
            os.remove(dst)
        try:
            os.link(src, dst)
        except OSError:
            shutil.copy2(src, dst)


def load_prebuilt(d, own=None):
    """(items with absolute exe paths under `d`, bins dir) from d/manifest.json. A file the
    manifest names that is not there is an error naming it: a shard never rebuilds. The files are
    also placed at the absolute paths they were built for (place_at_original_paths)."""
    try:
        with open(os.path.join(d, "manifest.json"), encoding="utf-8") as f:
            man = json.load(f)
    except (OSError, ValueError) as e:
        raise SystemExit(f"test-shard: prebuilt artifact is incomplete: cannot read {d}/manifest.json: {e}")
    items = [dict(i, exe=os.path.join(d, i["exe"])) for i in man.get("items", [])]
    for path in [i["exe"] for i in items] + [os.path.join(d, h) for h in man.get("helpers", [])]:
        if not os.path.isfile(path):
            raise SystemExit(f"test-shard: prebuilt artifact is incomplete: missing {path}")
    place_at_original_paths(d, man, own)
    return items, os.path.join(d, man.get("bins", "."))


def exe_env(item, env, libtest):
    e = dict(env)
    e["CARGO_MANIFEST_DIR"] = item["dir"]
    if item["pkg"]:
        e["CARGO_PKG_NAME"] = item["pkg"]
    if any("unstable-options" in a for a in libtest):
        e["RUSTC_BOOTSTRAP"] = "1"
    return e


def _group_members(pgid):
    """[(pid, command)] of the processes in group `pgid` (none when `ps` cannot say)."""
    try:
        out = subprocess.run(["ps", "-A", "-o", "pid=,pgid=,command="], capture_output=True,
                             text=True, timeout=20).stdout
    except (OSError, subprocess.SubprocessError):
        return []
    found = []
    for line in out.splitlines():
        parts = line.split(None, 2)
        if len(parts) == 3 and parts[1] == str(pgid) and parts[0].isdigit():
            found.append((int(parts[0]), parts[2]))
    return found


# How long to keep reading what a finished executable's leftover children still write.
DRAIN_S = 2.0


def run(cmd, cwd, env, limit=None, drain=DRAIN_S, echo=None):
    """(status, output). The executable runs in its own session. With `limit` seconds, a run that
    outlasts it is killed (with its process group) and ends `(124, output so far + a timeout
    line)`. Once the executable itself has exited, what it left running (a child that inherited
    the output pipe) is read for `drain` seconds at most, then killed and named in the output,
    so it cannot hold the shard open.

    With `echo`, the output is also passed on while the executable runs: each call gets whole
    lines, and the last one what remains of the returned text. A run whose output is held until
    it ends looks silent to MASON and is restarted."""
    import select
    import time
    p = subprocess.Popen(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, start_new_session=True,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    fd = p.stdout.fileno()
    os.set_blocking(fd, False)
    chunks = []
    partial = []  # read since the last newline, not yet passed on
    passed = 0  # characters of the output given to `echo`

    def keep(data):
        nonlocal passed
        chunks.append(data)
        if echo is None:
            return
        head, newline, tail = data.rpartition(b"\n")
        if not newline:
            partial.append(data)
            return
        lines = (b"".join(partial) + head + newline).decode("utf-8", "replace")
        partial[:] = [tail]
        passed += len(lines)
        echo(lines)

    def done(status, text):
        if echo is not None and text[passed:]:
            echo(text[passed:])
        return status, text

    start = time.monotonic()
    exited_at = None
    eof = False
    timed_out = False
    while not eof:
        now = time.monotonic()
        if exited_at is None and p.poll() is not None:
            exited_at = now
        if exited_at is not None and now - exited_at >= drain:
            break
        if exited_at is None and limit and now - start >= limit:
            timed_out = True
            break
        wait = 0.2
        if exited_at is not None:
            wait = min(wait, max(0.0, drain - (now - exited_at)))
        r, _, _ = select.select([fd], [], [], wait)
        if r:
            try:
                data = os.read(fd, 65536)
            except BlockingIOError:
                continue
            except OSError:
                break
            if not data:
                eof = True
            else:
                keep(data)
    left = [(pid, c) for pid, c in _group_members(p.pid) if pid != p.pid]
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except OSError:
        if timed_out:
            p.kill()
    p.wait()
    # Whatever the killed group had already written.
    try:
        while True:
            data = os.read(fd, 65536)
            if not data:
                break
            keep(data)
    except OSError:
        pass
    p.stdout.close()
    text = b"".join(chunks).decode("utf-8", "replace")

    def add(line):
        return text + ("" if text.endswith("\n") or not text else "\n") + line

    if timed_out:
        return done(124, add(f"(timed out after {limit:g} s)"))
    if left:
        exe = os.path.basename(cmd[0])
        for pid, c in left:
            text = add(f"test-shard: left running after {exe}: pid {pid} `{c}` (killed)")
    return done(p.returncode, text)


def exe_limit():
    """MASON_TEST_EXE_LIMIT_S as seconds, or None (no deadline) when unset or not positive."""
    try:
        v = float(os.environ.get("MASON_TEST_EXE_LIMIT_S", ""))
    except ValueError:
        return None
    return v if v > 0 else None


def listing(out):
    """The tests in `--list` output, or None when this was not libtest's listing."""
    names = []
    for line in out.splitlines():
        m = LISTED.match(line)
        if m and m.group(2) == "test":
            names.append(m.group(1))
    if names or re.search(r"^\d+ tests?, \d+ benchmarks?$", out, re.M):
        return names
    return None


IN_PLACE_MAX = 20  # more failing tests than this in one executable are not retried in place
# What `--report-time` puts after a test's verdict (` <0.123s>`); absent without it.
TIMED = r"(?: <\d+(?:\.\d+)?s>)?"
FAILED_LINE = re.compile(r"^test (.+) \.\.\. FAILED" + TIMED + "$", re.M)


def failed_names(out):
    """The tests libtest reported `FAILED` in `out`, once each, in order."""
    return list(dict.fromkeys(FAILED_LINE.findall(out)))


def rerun_in_place(item, names, flags, env, limit):
    """Run the executable once more for just `names` (`--exact`, the same libtest flags, the same
    directory and environment) and print one `test-shard: rerun in place: NAME: ok|FAILED` line per
    name. The retry's own libtest lines are not printed: the suite's parser would read its `ok`
    lines as results. A retry that timed out or never reported the test `ok` is a FAILED mark.
    Returns how many names it marked."""
    rc, out = run([item["exe"], "--exact"] + names + flags, item["dir"], env, limit)
    still = set(failed_names(out))
    for n in names:
        ok = (rc != 124 and n not in still
              and re.search(r"^test " + re.escape(n) + r" \.\.\. ok" + TIMED + "$", out, re.M) is not None)
        emit(f"test-shard: rerun in place: {n}: " + ("ok" if ok else "FAILED"))
    return len(names)


def emit(text):
    sys.stdout.write(text + ("" if text.endswith("\n") or not text else "\n"))
    sys.stdout.flush()


def strip_package(flags, name):
    """The cargo flags without `-p name` (or `--package name`, `-p=name`)."""
    out, i = [], 0
    while i < len(flags):
        f = flags[i]
        if f in ("-p", "--package") and i + 1 < len(flags) and flags[i + 1] == name:
            i += 2
            continue
        if f in (f"-p{name}", f"-p={name}", f"--package={name}"):
            i += 1
            continue
        out.append(f)
        i += 1
    return out


DOC_LIST = os.path.join(".mason", "doc-test-packages.txt")


def read_doc_list(root):
    """The package names in .mason/doc-test-packages.txt, or None when the file is absent."""
    try:
        with open(os.path.join(root, DOC_LIST), encoding="utf-8") as f:
            lines = f.read().splitlines()
    except OSError:
        return None
    return [l.strip() for l in lines if l.strip() and not l.strip().startswith("#")]


def named_packages(flags):
    """The package names `-p`/`--package` give in the cargo flags."""
    out, i = [], 0
    while i < len(flags):
        f = flags[i]
        if f in ("-p", "--package") and i + 1 < len(flags):
            out.append(flags[i + 1])
            i += 2
            continue
        if f.startswith(("-p=", "--package=")):
            out.append(f.split("=", 1)[1])
        elif f.startswith("-p") and len(f) > 2:
            out.append(f[2:])
        i += 1
    return out


def workspace_members(root, env):
    """The workspace's package names from `cargo metadata`, or None when it cannot be read."""
    rc, out = run(["cargo", "metadata", "--no-deps", "--format-version", "1"], root, env)
    if rc != 0:
        return None
    try:
        start = out.index("{")
        return {p["name"] for p in json.loads(out[start:])["packages"]}
    except (ValueError, KeyError):
        return None


def doc_flags_from_list(flags, listed):
    """The cargo flags for the doc run, cut down to the listed packages (possibly none)."""
    excluded, out, i = set(), [], 0
    while i < len(flags):
        f = flags[i]
        if f == "--exclude" and i + 1 < len(flags):
            excluded.add(flags[i + 1])
            i += 2
            continue
        if f.startswith("--exclude="):
            excluded.add(f.split("=", 1)[1])
            i += 1
            continue
        out.append(f)
        i += 1
    flags = out
    named = named_packages(flags)
    if named:
        for n in named:
            if n not in listed:
                flags = strip_package(flags, n)
        return flags
    flags = [f for f in flags if f not in ("--workspace", "--all")]
    for n in listed:
        if n not in excluded:
            flags += ["-p", n]
    return flags


# Between the cargo commands of several groups (decision 2924). A pick of several test targets is
# one invocation of this script with its groups' cargo commands in a row, so the executables of all
# of them are listed once and each shard takes a balanced share of the union.
GROUP_SEP = "+++"


def split_groups(words):
    """The cargo commands in `words`, one list of words each, split at GROUP_SEP."""
    out, cur = [], []
    for w in words:
        if w == GROUP_SEP:
            out.append(cur)
            cur = []
        else:
            cur.append(w)
    out.append(cur)
    return [g for g in out if g] or [[]]


def parse_group(words):
    """One group's cargo command taken apart: its environment, cargo flags, filters, libtest
    flags and name filters."""
    penv, flags, filters, libtest = split_cargo(words)
    lt_flags, wanted, exact = split_libtest(libtest)
    env = dict(os.environ)
    env.update(penv)
    doc_only = "--doc" in flags
    flags = [f for f in flags if f != "--doc"]
    selected = any(f.split("=", 1)[0] in TARGET_FLAGS for f in flags)
    return {"env": env, "flags": flags, "filters": filters, "libtest": libtest, "lt_flags": lt_flags,
            "wanted": wanted, "exact": exact, "doc_only": doc_only, "selected": selected}


def list_group_executables(groups, root, helpers=None, doc_flag_drop=False):
    """The test executables of all `groups`, once each. Every item says which groups reach it
    (`groups`: indexes), which is what a shard filters it by. A `--doc` group has none."""
    items, by_exe = [], {}
    for k, g in enumerate(groups):
        if g["doc_only"] and not doc_flag_drop:
            continue
        for item in list_executables(g["flags"], root, g["env"], helpers):
            seen = by_exe.get(item["exe"])
            if seen is None:
                item["groups"] = [k]
                by_exe[item["exe"]] = item
                items.append(item)
            elif k not in seen["groups"]:
                seen["groups"].append(k)
    return items


def run_doc_tests(g, root, shard, shards, lists, skip, doc_done):
    """The doc tests of group `g`, this shard's share, with cargo's own run so the lines are
    cargo's. Returns (listed tests kept, credited tests, names of what failed). A doc command an
    earlier group already ran (`doc_done`) does not run again."""
    flags, filters, libtest, lt_flags = g["flags"], g["filters"], g["libtest"], g["lt_flags"]
    wanted, exact, env, selected = g["wanted"], g["exact"], g["env"], g["selected"]
    matched = g["matched"]
    credited_total, kept_total = 0, 0
    docs = None
    no_lib = False
    doc_flags = list(flags)
    no_doc_packages = False
    listed = None if selected else read_doc_list(root)
    if listed is not None:
        members = workspace_members(root, env)
        missing = [n for n in listed if members is not None and n not in members]
        if missing:
            raise SystemExit(f"test-shard: {DOC_LIST} names a package that is not in the workspace: "
                             + ", ".join(missing))
        doc_flags = doc_flags_from_list(flags, listed)
        no_doc_packages = not named_packages(doc_flags)
        if no_doc_packages:
            print(f"test-shard: no doc tests to run ({DOC_LIST} lists none of the selected packages)")
    if not selected and no_doc_packages:
        docs, rc = [], 0
    elif not selected:
        key = (tuple(doc_flags), tuple(filters), tuple(libtest))
        if key in doc_done:
            return 0, 0, []
        doc_done.add(key)
        rc, out = run(doc_flags + ["--doc"] + filters + ["--", "--list"], root, env)
        docs = listing(out) if rc == 0 else None
        # A bin-only package named with `-p` has no doc tests and cargo refuses `--doc` for it:
        # drop it from the doc command and list again.
        while rc != 0:
            m = re.search(r"no library targets found in package `([^`]+)`", out)
            if not m:
                break
            doc_flags = strip_package(doc_flags, m.group(1))
            if not any(f in ("-p", "--package") or f.startswith(("-p=", "--package=")) for f in doc_flags):
                docs, rc = [], 0  # every named package was bin-only: no doc tests at all
                break
            rc, out = run(doc_flags + ["--doc"] + filters + ["--", "--list"], root, env)
            docs = listing(out) if rc == 0 else None
        # A package with no library (the cli is only a binary) has no doc tests: cargo says so
        # with an error, which is not a failing test.
        no_lib = rc != 0 and "no library targets found" in out
    if selected or (not selected and no_lib):
        doc_cmd = []
    elif docs is None:
        doc_cmd = [] if shard_of([], "doc-tests", shards) != shard else \
            doc_flags + ["--doc"] + filters + (["--"] + libtest if libtest else [])
    else:
        cands = docs
        if wanted:
            for w in wanted:
                if any(name_matches(n, [w], exact) for n in docs):
                    matched.add(w)
            cands = [n for n in docs if name_matches(n, wanted, exact)]
        mine = [n for n in cands if shard_of(lists, n, shards) == shard]
        if skip:
            credited_total += sum(1 for n in mine if n in skip)
            mine = [n for n in mine if n not in skip]
        doc_cmd = doc_flags + ["--doc"] + filters + ["--", "--exact"] + mine + (lt_flags if wanted else libtest) if mine else []
        kept_total += len(mine)
    failed = []
    if doc_cmd:
        rc, _ = run(doc_cmd, root, env, exe_limit(), echo=emit)
        if rc != 0:
            failed.append("doc tests")
    return kept_total, credited_total, failed


# Flags of a `cargo test` command that select packages or targets, with and without a value.
SELECT_VALUE_FLAGS = {"-p", "--package", "--exclude", "--test", "--bin", "--example", "--bench"}
SELECT_FLAGS = {"--workspace", "--all", "--lib", "--bins", "--tests", "--benches", "--examples",
                "--all-targets", "--doc"}


def first_line(line):
    """One line of the first list, `-p PKG (--test T | --lib | --bins) [-- names]`, or None."""
    words = line.split()
    names, pkg, targets = [], None, []
    if "--" in words:
        at = words.index("--")
        words, names = words[:at], words[at + 1:]
    i = 0
    while i < len(words):
        w, nxt = words[i], words[i + 1] if i + 1 < len(words) else None
        if w == "-p" and nxt:
            pkg = nxt
            i += 2
            continue
        if w == "--test" and nxt:
            targets.append(("test", nxt))
            i += 2
            continue
        if w not in ("--lib", "--bins"):
            return None
        targets.append(("lib" if w == "--lib" else "bin", None))
        i += 1
    if not pkg or not targets:
        return None
    return {"line": line, "pkg": pkg, "targets": targets, "exact": "--exact" in names,
            "names": [n for n in names if n != "--exact"]}


class FirstSet:
    """The tests a run runs before all others: what they are, and what became of them."""

    def __init__(self, lines, report):
        self.report = report
        parsed = [(l, first_line(l)) for l in lines]
        self.lines = [p for _, p in parsed if p]
        self.missing = [l for l, p in parsed if not p]
        self.passed, self.failed = set(), set()
        self.ran = set()      # (line index, name part or "") that a test with a verdict answered
        self.write(False)

    def select(self):
        """The cargo words that build every target the lines name."""
        words = []
        for p in dict.fromkeys(l["pkg"] for l in self.lines):
            words += ["-p", p]
        for kind, name in dict.fromkeys(t for l in self.lines for t in l["targets"]):
            words += ["--test", name] if kind == "test" else ["--lib" if kind == "lib" else "--bins"]
        return words

    def flags(self, flags):
        """`flags` (a group's cargo command) with its own selection replaced by the lines'."""
        out, i = [], 0
        while i < len(flags):
            f = flags[i]
            if f in SELECT_VALUE_FLAGS:
                i += 2
                continue
            if f not in SELECT_FLAGS and f.split("=", 1)[0] not in SELECT_VALUE_FLAGS:
                out.append(f)
            i += 1
        return out + self.select()

    def note(self, pkg, kind, target, name, ok):
        """A verdict of test `name` of that executable, from whatever the lines pick there."""
        hit = False
        for k, l in enumerate(self.lines):
            if l["pkg"] != pkg or not any(a == kind and (b is None or b == target) for a, b in l["targets"]):
                continue
            for part in l["names"] or [""]:
                if part == "" or (name == part if l["exact"] else part in name):
                    self.ran.add((k, part))
                    hit = True
        if hit:
            (self.passed if ok else self.failed).add(name)

    def picks(self, item, names):
        """The names of `item` (an executable's listing) that the lines pick."""
        out = []
        for n in names:
            for l in self.lines:
                if l["pkg"] == item["pkg"] and any(
                        a == item["kind"] and (b is None or b == item["name"]) for a, b in l["targets"]) and (
                        not l["names"] or name_matches(n, l["names"], l["exact"])):
                    out.append(n)
                    break
        return out

    def write(self, done):
        """The report, whole or not at all. The parts no test answered are `missing`."""
        if not self.report:
            return
        missing = list(self.missing)
        for k, l in enumerate(self.lines):
            missing += [f"{l['line']}: {part}" for part in (l["names"] or [""]) if (k, part) not in self.ran]
        body = {"done": done, "passed": sorted(self.passed - self.failed), "failed": sorted(self.failed),
                "missing": missing if done else []}
        tmp = self.report + ".tmp"
        try:
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump(body, f)
            os.replace(tmp, self.report)
        except OSError as e:
            print(f"test-shard: cannot write {self.report}: {e}")


def first_set(plan, groups, shards):
    """The first list of this run, or None: none is named, the run is split, or it reruns tests by
    name (the set has run in the run it follows)."""
    lines = plan.get("first_lines") or []
    if not lines or shards != 1 or any(g["exact"] and g["wanted"] for g in groups):
        return None
    return FirstSet(lines, plan.get("first_report"))


def run_first(first, groups, root):
    """Run the first list across every executable it names. Returns ((pkg, kind, target) to the
    names run, executables that failed, names rerun in place). A red stops nothing."""
    g = groups[0]
    env = dict(g["env"])
    # The run's build may have built the helper binaries of its own pick only.
    if not needs_helpers(groups):
        env.pop("MASON_TEST_HELPERS_BUILT", None)
    ran, failed, retried = {}, [], 0
    if not first.lines:
        return ran, failed, retried
    try:
        items = list_executables(first.flags(g["flags"]), root, env)
    except SystemExit as e:
        print(f"{e}; the first list runs with the rest")
        return ran, failed, retried
    libtest, lt = g["libtest"], g["lt_flags"]
    for item in items:
        e = exe_env(item, env, libtest)
        rc, out = run([item["exe"], "--list"], item["dir"], e)
        names = listing(out) if rc == 0 else None
        mine = first.picks(item, names or [])
        if not mine:
            continue
        ran[(item["pkg"], item["kind"], item["name"])] = set(mine)
        # Not cargo's `Running` line: what reads those takes the executable as finished.
        emit(f"test-shard: first list: {item['pkg']} {item['name']}")
        rc, out = run([item["exe"], "--exact"] + mine + lt, item["dir"], e, exe_limit(), echo=emit)
        ok = set(re.findall(r"^test (.+?) \.\.\. ok" + TIMED + "$", out, re.M))
        red = failed_names(out)
        if rc != 0:
            emit(f"error: test failed, to rerun pass `-p {item['pkg']} --test {item['name']}` (exit status {rc})"
                 + (f" (timed out after {exe_limit():g} s)" if rc == 124 and exe_limit() else ""))
            failed.append(item["name"])
            if rc != 124 and 0 < len(red) <= IN_PLACE_MAX:
                retried += rerun_in_place(item, red, lt, e, exe_limit())
        for n in mine:
            if n in ok or n in red:
                first.note(item["pkg"], item["kind"], item["name"], n, n in ok)
    return ran, failed, retried


def main():
    if os.environ.get("MASON_TEST_ENGINE") == "nextest":
        # #3347, decision 3137: the same command line, run by cargo-nextest. This file stays the
        # entry the daemon and the workflow know; scripts/nextest-run.py does the work.
        here = os.path.dirname(os.path.abspath(__file__))
        target = os.path.join(here, "nextest-run.py")
        os.execv(sys.executable, [sys.executable, "-I", target] + sys.argv[1:])
    ap = argparse.ArgumentParser(usage="test-shard.py [--run-json F] [--shard K] [--shards N] -- <cargo test command>")
    # A landing run on this Mac is told the names it leaves out in this file, not in run.json.
    # Popped, so that the tests and what they start do not inherit it.
    listed = os.environ.pop("MASON_RUN_JSON", None)
    # Tests flaky under load: left out of the parallel pass and run one at a time after it
    # (decision 4786). Popped for the same reason.
    serial = set(os.environ.pop("MASON_SERIAL_TESTS", "").split())
    ap.add_argument("--run-json", default=listed or ".mason/run.json")
    ap.add_argument("--shard", type=int, default=int(os.environ.get("MASON_SHARD", "0") or "0"))
    ap.add_argument("--shards", type=int, default=0)
    ap.add_argument("--prebuilt", default=os.environ.get("MASON_PREBUILT") or None,
                    help="run the executables a build job shipped in DIR; never calls cargo to build")
    ap.add_argument("--emit-manifest", default=os.environ.get("MASON_EMIT_MANIFEST") or None,
                    help="build, copy the test executables and helper binaries to DIR, write "
                         "DIR/manifest.json and exit")
    ap.add_argument("cargo", nargs=argparse.REMAINDER)
    args = ap.parse_args()
    words = args.cargo[1:] if args.cargo[:1] == ["--"] else args.cargo
    if not words:
        ap.error("give the cargo test command after --")
    try:
        with open(args.run_json, encoding="utf-8") as f:
            plan = json.load(f)
        if not isinstance(plan, dict):
            raise ValueError("not an object")
    except (OSError, ValueError) as e:
        if args.run_json != listed:
            raise SystemExit(f"test-shard: cannot read {args.run_json}: {e}")
        # A list that cannot be read leaves nothing out.
        print(f"test-shard: cannot read {args.run_json}: {e}; running every test")
        plan = {}
    groups = [parse_group(w) for w in split_groups(words)]
    if args.emit_manifest:
        helpers = []
        items0 = list_group_executables(groups, os.getcwd(), helpers, doc_flag_drop=True)
        pack_helpers(groups, items0, helpers)
        man = emit_manifest(items0, helpers, args.emit_manifest)
        print(f"test-shard: emitted {len(man['items'])} executables and {len(man['helpers'])} helpers "
              f"to {args.emit_manifest}")
        return 0
    lists = plan.get("shard_lists") or []
    shards = args.shards or int(plan.get("shards") or 0) or len(lists) or 1
    shard = args.shard
    if not 1 <= shard <= shards:
        raise SystemExit(f"test-shard: shard {shard} is not one of 1..{shards} (set MASON_SHARD)")
    lists = [set(l) for l in lists]
    first = set(plan.get("first") or [])
    # Tests the daemon already knows are green on this tree (decision 2864): left out of `mine`.
    skip = set(plan.get("skip") or [])
    # Tests the project's test groups leave out of this step: not run, and no credit for them.
    leave = set(plan.get("leave") or [])
    credited_total = 0
    left_total = 0

    root = os.getcwd()
    # A name filter that matched a listed test in any binary this shard listed, per group.
    for g in groups:
        g["matched"] = set()
    # Before any build of the run's own: the report is there for as long as the set runs.
    first_of = None if args.prebuilt else first_set(plan, groups, shards)
    # Executables of every group, once each (decision 2924). Cargo refuses `--doc` with --no-run
    # and with a target selector.
    prebuilt = args.prebuilt if not all(g["doc_only"] for g in groups) else None
    elsewhere = foreign_root(prebuilt) if prebuilt else None
    if prebuilt and not elsewhere:
        items, bins = load_prebuilt(prebuilt)
        for i in items:
            i.setdefault("groups", [0])
        env_bins = bins
    else:
        helpers = None
        if elsewhere:
            # A node runs this shard in another slot than the build's (#4434). The tests bake the
            # build's paths in, and that slot is not ours to write: build here.
            print(f"test-shard: the prebuilt tests were built in {elsewhere}, this run's target "
                  f"directory is {own_target_root()}; building here instead")
            sys.stdout.flush()
            helpers = []
            for g in groups:
                g["env"].pop("MASON_PREBUILT", None)
        items = list_group_executables(groups, root, helpers)
        if elsewhere:
            # The suite's commands say the helpers are built already; here they are not.
            pack_helpers(groups, items, helpers)
        env_bins = None
    if env_bins:
        for g in groups:
            g["env"]["MASON_PREBUILT_BINS"] = env_bins
    if not items and not all(g["doc_only"] for g in groups):
        print("test-shard: no test executable found", file=sys.stderr)
        return 1
    failed, ran_exes, kept_total, retried = [], 0, 0, 0
    alone_later = []
    ran_first = {}
    if first_of:
        ran_first, failed, retried = run_first(first_of, groups, root)
        first_of.write(True)
        ran_exes += len(ran_first)
        kept_total += sum(len(v) for v in ran_first.values())
    for item in items:
        gs = [groups[k] for k in item.get("groups", [0]) if k < len(groups)] or [groups[0]]
        g0 = gs[0]
        env, libtest, lt_flags = g0["env"], g0["libtest"], g0["lt_flags"]
        wanted_any = any(g["wanted"] for g in gs)
        e = exe_env(item, env, libtest)
        rc, out = run([item["exe"], "--list"], item["dir"], e)
        if rc != 0:
            rc, out = run([item["exe"], "--list"], item["dir"], e)
        if rc != 0:
            # Skipping it would leave this shard's share of its tests run by nobody.
            emit(out)
            raise SystemExit(f"test-shard: `{item['exe']} --list` failed twice (exit status {rc}): "
                             f"cannot list the tests of {item['name']}")
        names = listing(out)
        if names is None:
            # It cannot filter by name: the whole executable, on one shard.
            if shard_of([], "bin:" + item["name"], shards) != shard:
                continue
            cmd = [item["exe"]] + g0["filters"] + libtest
            kept = None
        else:
            # What the groups that reach this executable pick, together: a test picked by two
            # groups runs once.
            picked = set()
            for g in gs:
                cands = [n for n in names if all(f in n for f in g["filters"])]
                if g["wanted"]:
                    for w in g["wanted"]:
                        if any(name_matches(n, [w], g["exact"]) for n in cands):
                            g["matched"].add(w)
                    cands = [n for n in cands if name_matches(n, g["wanted"], g["exact"])]
                picked.update(cands)
            cands = [n for n in names if n in picked]
            mine = [n for n in cands if shard_of(lists, n, shards) == shard]
            if leave:
                left_total += sum(1 for n in mine if n in leave)
                mine = [n for n in mine if n not in leave]
            if skip:
                credited_total += sum(1 for n in mine if n in skip)
                mine = [n for n in mine if n not in skip]
            done = ran_first.get((item["pkg"], item.get("kind"), item["name"]))
            if done:
                mine = [n for n in mine if n not in done]
            lt = next((g["lt_flags"] for g in gs if g["wanted"]), libtest)
            alone = [n for n in mine if n in serial]
            if alone:
                mine = [n for n in mine if n not in serial]
                alone_later.append((item, alone, e, lt))
            if not mine:
                continue
            kept = len(mine)
            head = [n for n in mine if n in first]
            if head:
                # The task's own reds run first, in one invocation; a red stops the shard.
                mine = [n for n in mine if n not in first]
                emit(f"     Running {item['src']} ({item['exe']})")
                rc, _ = run([item["exe"], "--exact"] + head + lt, item["dir"], e, exe_limit(), echo=emit)
                ran_exes += 1
                kept_total += len(head)
                if rc != 0:
                    emit(f"error: test failed, to rerun pass `-p {item['pkg']} --test {item['name']}` (exit status {rc})"
                         + (f" (timed out after {exe_limit():g} s)" if rc == 124 and exe_limit() else ""))
                    failed.append(item["name"])
                    print("test-shard: stopped at a red from the first list")
                    print(f"test-shard: shard {shard} of {shards}: {ran_exes} executables, {kept_total} listed tests, "
                          f"0 unmatched names, {len(failed)} failed: " + ", ".join(failed))
                    sys.stdout.flush()
                    return 1
                if not mine:
                    continue
                kept = len(mine)
            cmd = [item["exe"], "--exact"] + mine + lt
        emit(f"     Running {item['src']} ({item['exe']})")
        rc, out = run(cmd, item["dir"], e, exe_limit(), echo=emit)
        ran_exes += 1
        kept_total += kept or 0
        if rc != 0:
            emit(f"error: test failed, to rerun pass `-p {item['pkg']} --test {item['name']}` (exit status {rc})"
                 + (f" (timed out after {exe_limit():g} s)" if rc == 124 and exe_limit() else ""))
            failed.append(item["name"])
            # A failed executable that listed its tests is run once more here, where it is built;
            # the daemon reads the marks as its immediate rerun (decision 2754).
            if rc != 124 and names is not None:
                again = failed_names(out)
                if 0 < len(again) <= IN_PLACE_MAX:
                    retried += rerun_in_place(item, again, next((g["lt_flags"] for g in gs if g["wanted"]), libtest), e, exe_limit())
    # The tests that run alone, once every parallel pass is over.
    for item, alone, e, lt in alone_later:
        if not any(f.startswith("--test-threads") for f in lt):
            lt = lt + ["--test-threads=1"]
        emit(f"     Running {item['src']} ({item['exe']})")
        rc, out = run([item["exe"], "--exact"] + alone + lt, item["dir"], e, exe_limit(), echo=emit)
        ran_exes += 1
        kept_total += len(alone)
        if rc != 0:
            emit(f"error: test failed, to rerun pass `-p {item['pkg']} --test {item['name']}` (exit status {rc})"
                 + (f" (timed out after {exe_limit():g} s)" if rc == 124 and exe_limit() else ""))
            failed.append(item["name"])
            again = failed_names(out)
            if rc != 124 and 0 < len(again) <= IN_PLACE_MAX:
                retried += rerun_in_place(item, again, lt, e, exe_limit())
    # Doc tests, with cargo's own run so the lines are cargo's; each group's own, a command two
    # groups share runs once.
    doc_done = set()
    for g in groups:
        kept_doc, credited, bad = run_doc_tests(g, root, shard, shards, lists, skip, doc_done)
        kept_total += kept_doc
        credited_total += credited
        failed += bad
    unmatched = []
    for g in groups:
        unmatched += [w for w in dict.fromkeys(g["wanted"]) if w not in g["matched"] and w not in unmatched]
    if credited_total:
        print(f"test-shard: {credited_total} credited test(s) not run")
    if left_total:
        print(f"test-shard: {left_total} test(s) left out by test groups")
    for w in unmatched:
        print(f"test-shard: name matched no test: {w}")
    print(f"test-shard: shard {shard} of {shards}: {ran_exes} executables, {kept_total} listed tests, "
          f"{len(unmatched)} unmatched names, "
          + (f"{retried} rerun in place, " if retried else "") +
          f"{len(failed)} failed" + (": " + ", ".join(failed) if failed else ""))
    sys.stdout.flush()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
