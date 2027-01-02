# SPDX-License-Identifier: GPL-3.0-or-later
"""Run the cargo-workspace suite with cargo-nextest (#3347, decision 3137).

    python3 -I scripts/nextest-run.py [--shard K] [--shards N] -- <cargo test command>
    python3 -I scripts/nextest-run.py --convert < nextest-output

`scripts/test-shard.py` hands over to this script when MASON_TEST_ENGINE=nextest, so the commands in
`.mason/mason.toml` keep the shape the daemon recognises (`shard_command`, `{tests_for_change}`
groups joined by `+++`) and only the engine changes. The words after `--` are the same `cargo
test` command the suite always had; this script keeps its package and target selection and its
name filters and runs `cargo nextest run` instead:

* one process per test, every test binary scheduled together, `--no-fail-fast`;
* per-test timeouts and one retry from `.config/nextest.toml` (a hung test ends at its own
  `terminate-after`, not at the suite's 60 minutes);
* nextest's lines are turned into the libtest lines the suite's regex parser reads
  (`test NAME ... ok <1.234s>`), see [`Converter`];
* a sharded run uses `--partition hash:K/N`; with MASON_PREBUILT it runs from the archive the
  build job made (`cargo nextest archive`), with MASON_EMIT_MANIFEST it makes that archive and exits;
* doc tests still run through `cargo test --doc` (nextest cannot run them), on one shard.

`skip` in `.mason/run.json` (tests already known green) becomes a nextest filterset that leaves
them out. `shard_lists` and `first` are not read: the hash partition replaces the lists and every
test runs to the end anyway.

`first_lines` (test-shard.py, s4984) is a `cargo nextest run` of its own before the others, and the
others leave out what it ran.
"""

import argparse
import filecmp
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

# Equal to the version in scripts/install-nextest.sh.
NEXTEST_VERSION = "0.9.100"
ARCHIVE = "tests.tar.zst"
HELPERS = "helpers"
# What the libtest engine's build leaves in a pack (scripts/test-shard.py --emit-manifest).
LIBTEST_PACK = "manifest.json"
# The longest filterset given as one argument: Linux refuses a single argument over 128 KiB.
MAX_EXPR = 100_000

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
# A status line: `[TRY n ]STATUS [ 1.234s] BINARY NAME`; `[> 60.000s]` marks a test still running. The
# status word is not a fixed list: nextest shortens it after `TRY n` (TIMEOUT -> TMT, SIGABRT -> ABRT,
# LEAK-FAIL -> LKFAIL) and may write `FAIL + LEAK` or `ABORT SIG 10`.
LINE = re.compile(
    r"^\s*(?:TRY (\d+) )?([A-Z][A-Z-]*(?: \+ [A-Z]+| SIG)?(?: \d+(?:/\d+)?)?)"
    r"\s+\[\s*(>?)\s*([0-9.]+)s\]\s+(\S+)\s+(\S.*?)\s*$")
# `RETRY 2/2 [         ] BINARY NAME`: how many attempts the test gets.
RETRY = re.compile(r"^\s*(?:RETRY|DELAY) \d+/(\d+)\s+\[[^\]]*\]\s+(\S+)\s+(\S.*?)\s*$")
PASSED = ("PASS", "LEAK", "SLOW", "SLOW + LEAK")
TIMED_OUT = ("TIMEOUT", "TMT")


def _load_shard_helpers():
    """scripts/test-shard.py's command-line readers (its name has a hyphen, and -I drops the
    script's directory from sys.path)."""
    here = os.path.dirname(os.path.abspath(__file__))
    spec = importlib.util.spec_from_file_location("test_shard", os.path.join(here, "test-shard.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class Converter:
    """nextest's status lines in, libtest's result lines out.

    PASS -> `test N ... ok <t>`; any final status that is not a pass -> `test N ... FAILED <t>`, one
    this script has never seen included, so no red test drops out of the results (a timeout also
    gets the line libtest prints for a slow test, and a `test-shard: timed out:` line). A failed
    attempt is reported once no retry is left; a test that failed an attempt and passed a later one
    prints its failed line and then `test-shard: rerun in place: N: ok`, which the daemon reads as a
    flaky pass (decision 2754). A test still running prints `test N has been running for over S
    seconds`. One result per test of a binary."""

    def __init__(self):
        self.done = set()   # (binary, name) whose result line is out
        self.failed = {}    # (binary, name) -> (seconds, kind) of the last failed attempt, not yet reported
        self.attempts = {}  # (binary, name) -> how many attempts nextest gives it, once it retries
        self.binaries = set()
        self.results = []   # (binary, name, passed), one per result line
        self.passed = self.red = self.flaky = self.timed_out = 0

    def feed(self, raw):
        line = ANSI.sub("", raw.rstrip("\n"))
        r = RETRY.match(line)
        if r:
            self.attempts[(r.group(2), r.group(3))] = int(r.group(1))
            return []
        m = LINE.match(line)
        if not m or m.group(2).startswith("SETUP"):
            return []
        attempt, kind, running, secs, binary, name = m.groups()
        self.binaries.add(binary)
        secs_f = float(secs)
        key = (binary, name)
        if key in self.done:
            return []
        if running:
            return [f"test {name} has been running for over {int(secs_f)} seconds"]
        if kind not in PASSED and not kind.startswith("FLAKY"):
            if attempt and int(attempt) != self.attempts.get(key):
                self.failed[key] = (secs_f, kind)
                return []
            return self._red(key, secs_f, kind)
        self.done.add(key)
        self.results.append((binary, name, True))
        prior = self.failed.pop(key, None)
        if prior is not None or kind.startswith("FLAKY") or (attempt and int(attempt) > 1):
            self.flaky += 1
            first = prior[0] if prior else secs_f
            return [f"test {name} ... FAILED <{first:.3f}s>",
                    f"test-shard: rerun in place: {name}: ok",
                    f"test-shard: flaky: {name} passed on a retry"]
        self.passed += 1
        return [f"test {name} ... ok <{secs_f:.3f}s>"]

    def _red(self, key, secs, kind):
        name = key[1]
        self.done.add(key)
        self.failed.pop(key, None)
        self.red += 1
        self.results.append((key[0], key[1], False))
        out = []
        if kind in TIMED_OUT:
            self.timed_out += 1
            out += [f"test {name} has been running for over {int(secs)} seconds",
                    f"test-shard: timed out: {name}"]
        out.append(f"test {name} ... FAILED <{secs:.3f}s>")
        return out

    def finish(self):
        """The end of one nextest run. A test whose attempts all failed and whose final line never
        came is red. The next group's run may run the same test again and reports it itself."""
        out = []
        for key, (secs, kind) in list(self.failed.items()):
            out += self._red(key, secs, kind)
        self.done.clear()
        self.attempts.clear()
        return out


def convert_stream(src, dst, conv=None):
    """Copy `src` to `dst`: the lines nextest prints for a pass are replaced by the converted
    lines, every other line (failure output, compile messages) is passed on unchanged."""
    conv = conv or Converter()
    for raw in src:
        out = conv.feed(raw)
        if not LINE.match(ANSI.sub("", raw.rstrip("\n"))):
            dst.write(raw if raw.endswith("\n") else raw + "\n")
        for o in out:
            dst.write(o + "\n")
        dst.flush()
    for o in conv.finish():
        dst.write(o + "\n")
    dst.flush()
    return conv


def nextest_filters(group, archive):
    """`cargo nextest run` words for one group. `group` comes from test-shard's parse_group. In
    archive mode nextest accepts none of cargo's flags (the archive is already built), so what they
    select becomes a filterset and the rest, such as `--target-dir DIR`, is dropped."""
    flags = list(group["flags"])
    flags = flags[flags.index("test") + 1:] if "test" in flags else flags
    words, i = [], 0
    pkgs, excluded, bins, kinds = [], [], [], []
    while i < len(flags):
        f = flags[i]
        nxt = flags[i + 1] if i + 1 < len(flags) else None
        if f == "--config" and nxt is not None:
            i += 2
            continue
        if f == "--no-fail-fast":  # build_commands gives it, and nextest takes it once
            i += 1
            continue
        if f == "--exclude" and nxt is not None:
            excluded.append(nxt)
            words += [f, nxt]
            i += 2
            continue
        if f.startswith("--exclude="):
            excluded.append(f.split("=", 1)[1])
        if f in ("-p", "--package") and nxt is not None:
            pkgs.append(nxt)
            words += [f, nxt]
            i += 2
            continue
        if f.startswith(("-p=", "--package=")):
            pkgs.append(f.split("=", 1)[1])
        if f in ("--test", "--bin") and nxt is not None:
            bins.append(nxt)
            words += [f, nxt]
            i += 2
            continue
        if f == "--lib":
            kinds.append("lib")
        if f == "--bins":
            kinds.append("bin")
        if f == "--tests":
            kinds.append("test")
        words.append(f)
        i += 1
    if not archive:
        return words, None
    parts = []
    if pkgs:
        parts.append("(" + " | ".join(f"package(={p})" for p in pkgs) + ")")
    sel = [f"binary(={b})" for b in bins] + [f"kind({k})" for k in kinds]
    if sel:
        parts.append("(" + " | ".join(sel) + ")")
    parts += [f"not package(={p})" for p in excluded]
    return [], " & ".join(parts) or None


def strip_config(words):
    """Drop `--config KEY=VALUE` wherever it stands. The suite's command puts it after a narrowed
    pick's `-- name` filters, where it would be read as a libtest flag and its value as a test name
    that matches nothing. nextest needs no cargo config here (no libtest `-Z` runner)."""
    out, i = [], 0
    while i < len(words):
        if words[i] == "--config" and i + 1 < len(words):
            i += 2
            continue
        if words[i].startswith("--config="):
            i += 1
            continue
        out.append(words[i])
        i += 1
    return out


def exact_filters(names):
    """Filtersets, each short enough for one argument, for names given with `--exact`: a test whose
    name is the given one, or ends in `::` and it. `run_check` scopes by a bare fn name, a rerun
    gives the module path; libtest's `--exact` would match only the full path, so a bare name would
    select nothing. nextest runs what any of its `-E` arguments matches."""
    out, cur, size = [], [], 0
    for n in names:
        alt = f"test(/(^|::){re.escape(n).replace('/', chr(92) + '/')}$/)"
        if cur and size + len(alt) > MAX_EXPR:
            out.append(" | ".join(cur))
            cur, size = [], 0
        cur.append(alt)
        size += len(alt) + 3
    if cur:
        out.append(" | ".join(cur))
    return out


def skip_filter(skip):
    """The filterset that leaves out the tests already green. A list too long for one argument
    gives none: those tests run again, which costs time and proves the same."""
    if not skip:
        return None
    expr = "not (" + " | ".join(f"test(={n})" for n in sorted(skip)) + ")"
    return expr if len(expr) <= MAX_EXPR else None


def binary_of(binary):
    """(pkg, kind, target) of a nextest binary id: `pkg`, `pkg::bin/NAME` or `pkg::NAME`."""
    pkg, sep, target = binary.partition("::")
    if not sep:
        return pkg, "lib", pkg
    if target.startswith("bin/"):
        return pkg, "bin", target[4:]
    return pkg, "test", target


def first_filter(first):
    """The filterset of the first list's lines."""
    parts = []
    for l in first.lines:
        kinds = [f"binary(={n})" if k == "test" else f"kind({k})" for k, n in l["targets"]]
        expr = f"package(={l['pkg']}) & ({' | '.join(kinds)})"
        if l["names"]:
            eq = "=" if l["exact"] else ""
            expr += " & (" + " | ".join(f"test({eq}{n})" for n in l["names"]) + ")"
        parts.append(f"({expr})")
    return " | ".join(parts)


def ran_filter(results):
    """The filterset that leaves out the tests of `results`, or None (nothing, or too long: they
    then run again)."""
    by_binary = {}
    for binary, name, _ in results:
        by_binary.setdefault(binary_of(binary), []).append(name)
    parts = []
    for (pkg, kind, target), names in by_binary.items():
        where = {"lib": "kind(lib)", "bin": f"kind(bin) & binary(={target})"}.get(kind, f"binary(={target})")
        tests = " | ".join(f"test(={n})" for n in names)
        parts.append(f"(package(={pkg}) & {where} & ({tests}))")
    expr = "not (" + " | ".join(parts) + ")"
    return expr if parts and len(expr) <= MAX_EXPR else None


def run_first(first, groups, conv):
    """`cargo nextest run` for the first list alone. Returns its exit status."""
    g = groups[0]
    words, _ = nextest_filters(dict(g, flags=first.flags(g["flags"])), False)
    cmd = ["cargo", "nextest", "run", "--no-fail-fast", "--no-tests=pass", "--color", "never"]
    cmd += words + ["-E", first_filter(first)]
    env = dict(g["env"])
    # The run's build may have built the helper binaries of its own pick only.
    if not _load_shard_helpers().needs_helpers(groups):
        env.pop("MASON_TEST_HELPERS_BUILT", None)
    env.setdefault("NO_COLOR", "1")
    rc = run_converted(cmd, env, conv)
    for binary, name, ok in conv.results:
        first.note(*binary_of(binary), name, ok)
    return rc


def build_commands(groups, shard, shards, archive_dir=None, skip=None, extra=(), ran=None):
    """The `cargo nextest run` commands, one per group, as argument lists."""
    cmds = []
    skip = skip or set()
    archive = os.path.join(archive_dir, ARCHIVE) if archive_dir else None
    for g in groups:
        if g["doc_only"]:
            continue
        words, selector = nextest_filters(g, archive is not None)
        # A shard may draw no test, and a narrowed group may match none: libtest calls that green,
        # and the daemon judges a run of no tests by its summary line.
        cmd = ["cargo", "nextest", "run", "--no-fail-fast", "--no-tests=pass", "--color", "never"] + list(extra)
        if archive:
            cmd += ["--archive-file", archive, "--workspace-remap", os.getcwd()]
        cmd += words
        exact_names = g["exact"] and g["wanted"]
        if exact_names:
            wanted = [n for n in g["wanted"] if n not in skip]
            if not wanted:
                continue
            picks, left_out = exact_filters(wanted), None
        else:
            picks, left_out = [None], skip_filter(skip)
        for pick in picks:
            exprs = [e for e in (selector, left_out, ran, pick) if e]
            if exprs:
                cmd += ["-E", " & ".join(f"({e})" for e in exprs)]
        if shards > 1:
            cmd += ["--partition", f"hash:{shard}/{shards}"]
        cmd += list(g["filters"])
        if not exact_names:
            cmd += list(g["wanted"])
        cmds.append((cmd, g["env"]))
    return cmds


def archive_command(archive_dir, target):
    return ["cargo", "nextest", "archive", "--workspace", "--all-targets", "--target-dir", target,
            "--archive-file", os.path.join(archive_dir, ARCHIVE)]


def target_dir(groups):
    """The suite's target directory: the command's `--target-dir`, else CARGO_TARGET_DIR, else the
    suite's own (scripts/lib-target-dir.sh)."""
    for g in groups:
        for k, f in enumerate(g["flags"]):
            if f == "--target-dir" and k + 1 < len(g["flags"]):
                return g["flags"][k + 1]
            if f.startswith("--target-dir="):
                return f.split("=", 1)[1]
    return groups[0]["env"].get("CARGO_TARGET_DIR") or os.path.join(
        os.path.expanduser("~"), ".cache", "mason-target", os.path.basename(os.getcwd()))


def forget(path):
    if os.path.lexists(path):
        os.remove(path)


def emit_archive(out, env, target, ts):
    """Build once: the archive of every test binary, then the helper binaries, shipped in
    `out/helpers/` beside it. The helpers come second and from the same target directory: `masond`
    carries the `test-config` feature, which the archive's build of it does not. A helper that is
    missing fails the build, naming it, instead of every test that starts it (#3327)."""
    os.makedirs(out, exist_ok=True)
    forget(os.path.join(out, LIBTEST_PACK))
    env = dict(env, CARGO_TARGET_DIR=target)
    rc = subprocess.call(archive_command(out, target), env=env)
    if rc != 0:
        return rc
    here = os.path.dirname(os.path.abspath(__file__))
    rc = subprocess.call(["bash", os.path.join(here, "build-test-helpers.sh"), "--workspace"], env=env)
    if rc != 0:
        return rc
    src, hd = os.path.join(target, "debug"), os.path.join(out, HELPERS)
    names = ts.helper_names()
    missing = [n for n in names if not os.path.isfile(os.path.join(src, n))]
    if missing:
        print("nextest-run: the archive lacks the helper binaries " + ", ".join(missing)
              + f" (looked in {src}); the tests that start them would all fail", file=sys.stderr)
        return 1
    # Every other stand-in the archive's build made (`env!("CARGO_BIN_EXE_fake-copilot")`).
    names += [n for n in sorted(os.listdir(src))
              if n.startswith("fake-") and "." not in n and n not in names]
    shutil.rmtree(hd, ignore_errors=True)
    os.makedirs(hd)
    for n in names:
        shutil.copy2(os.path.join(src, n), os.path.join(hd, n))
    print(f"nextest-run: archived the tests and {len(names)} helpers to {out}")
    return 0


def place_helpers(prebuilt, target):
    """Put the shipped helper binaries where `env!("CARGO_BIN_EXE_...")` says they are, the suite's
    target directory, and return their directory. A file already there is left alone, and a new one
    is renamed into place: macOS kills a process whose signed executable is written over."""
    src = os.path.join(prebuilt, HELPERS)
    if not os.path.isdir(src):
        return None
    dst = os.path.join(target, "debug")
    os.makedirs(dst, exist_ok=True)
    for name in os.listdir(src):
        a, b = os.path.join(src, name), os.path.join(dst, name)
        if os.path.isfile(b) and filecmp.cmp(a, b):
            continue
        tmp = f"{b}.{os.getpid()}.tmp"
        shutil.copy2(a, tmp)
        os.replace(tmp, b)
    return os.path.abspath(src)


def doc_command(g, root):
    """The whole `cargo test --doc` command for a group that selects no target and no test name, cut
    down to the packages in .mason/doc-test-packages.txt, or None. The group's flags already start
    with `cargo test`."""
    if g["selected"] or g["wanted"] or g["filters"]:
        return None
    ts = _load_shard_helpers()
    flags = list(g["flags"])
    listed = ts.read_doc_list(root)
    if listed is not None:
        flags = ts.doc_flags_from_list(flags, listed)
        if not ts.named_packages(flags):
            return None
    return flags + ["--doc", "--"] + list(g["lt_flags"])


def nextest_installed():
    """True when `cargo nextest` runs here."""
    try:
        return subprocess.call(["cargo", "nextest", "--version"], stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL) == 0
    except OSError:
        return False


def run_libtest_engine(args):
    """Hand this very command to the libtest engine of scripts/test-shard.py. Does not return."""
    env = dict(os.environ)
    env.pop("MASON_TEST_ENGINE", None)
    here = os.path.dirname(os.path.abspath(__file__))
    rest = sys.argv[1:]
    if args.emit_manifest:
        # A slot's pack directory may hold the archive of an earlier run.
        forget(os.path.join(args.emit_manifest, ARCHIVE))
    if not args.shards and env.get("MASON_SHARDS"):
        # That engine reads the number of shards from run.json only.
        rest = ["--shards", env["MASON_SHARDS"]] + rest
    if not os.path.exists(args.run_json) and "--run-json" not in rest:
        fd, empty = tempfile.mkstemp(prefix="mason-run-", suffix=".json")
        with os.fdopen(fd, "w") as f:
            f.write("{}")
        rest = ["--run-json", empty] + rest
    sys.stdout.flush()
    os.execve(sys.executable, [sys.executable, "-I", os.path.join(here, "test-shard.py")] + rest, env)


def run_converted(cmd, env, conv):
    p = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    convert_stream(p.stdout, sys.stdout, conv)
    return p.wait()


def main():
    ap = argparse.ArgumentParser(usage="nextest-run.py [--shard K] [--shards N] -- <cargo test command>")
    # The file test-shard.py reads instead of run.json, when MASON names one.
    listed = os.environ.get("MASON_RUN_JSON")
    ap.add_argument("--run-json", default=listed or ".mason/run.json")
    ap.add_argument("--shard", type=int, default=int(os.environ.get("MASON_SHARD", "1") or "1"))
    ap.add_argument("--shards", type=int, default=0)
    ap.add_argument("--prebuilt", default=os.environ.get("MASON_PREBUILT") or None)
    ap.add_argument("--emit-manifest", default=os.environ.get("MASON_EMIT_MANIFEST") or None)
    ap.add_argument("--convert", action="store_true", help="filter nextest's output on stdin to libtest lines")
    ap.add_argument("--plan", action="store_true", help="print the commands instead of running them")
    ap.add_argument("cargo", nargs=argparse.REMAINDER)
    args = ap.parse_args()
    if args.convert:
        convert_stream(sys.stdin, sys.stdout)
        return 0
    words = args.cargo[1:] if args.cargo[:1] == ["--"] else args.cargo
    if not words:
        ap.error("give the cargo test command after --")
    has = lambda name: bool(args.prebuilt) and os.path.exists(os.path.join(args.prebuilt, name))
    if not args.plan and has(LIBTEST_PACK) and not has(ARCHIVE):
        # The build of this run had no nextest: its pack is the libtest engine's.
        run_libtest_engine(args)
    if not args.plan and not nextest_installed():
        if has(ARCHIVE):
            print("nextest-run: the tests were built as a nextest archive and cargo-nextest is not "
                  "installed here (scripts/install-nextest.sh)", file=sys.stderr)
            return 1
        # A machine without the pinned nextest (a node not yet set up, docs/nodes.md) runs the
        # libtest engine, its build (`--emit-manifest`) included, instead of printing nothing.
        if not args.prebuilt:
            print("nextest-run: cargo-nextest is not installed here (scripts/install-nextest.sh); "
                  "running the libtest engine of scripts/test-shard.py", file=sys.stderr)
            run_libtest_engine(args)
    ts = _load_shard_helpers()
    # Not before the hand-overs above, which need it: the tests do not inherit it.
    os.environ.pop("MASON_RUN_JSON", None)
    serial = sorted(set(os.environ.pop("MASON_SERIAL_TESTS", "").split()))
    # Tests flaky under load: not in the parallel pass, one at a time after it (decision 4786).
    only = " | ".join(f"test(={n})" for n in serial) or None
    without = f"not ({only})" if only else None
    plan = {}
    try:
        with open(args.run_json, encoding="utf-8") as f:
            plan = json.load(f)
    except (OSError, ValueError):
        pass
    if not isinstance(plan, dict):
        plan = {}
    groups = [ts.parse_group(strip_config(w)) for w in ts.split_groups(words)]
    env = groups[0]["env"]
    if args.emit_manifest:
        return emit_archive(args.emit_manifest, env, target_dir(groups), ts)
    shards = args.shards or int(os.environ.get("MASON_SHARDS") or 0) or int(plan.get("shards") or 0) or 1
    shard = args.shard
    if not 1 <= shard <= shards:
        raise SystemExit(f"nextest-run: shard {shard} is not one of 1..{shards} (set MASON_SHARD)")
    skip = set(plan.get("skip") or [])
    prebuilt = args.prebuilt
    if prebuilt and not os.path.exists(os.path.join(prebuilt, ARCHIVE)) and not all(g["doc_only"] for g in groups):
        print(f"nextest-run: the prebuilt archive {os.path.join(prebuilt, ARCHIVE)} is missing; "
              "it is never rebuilt here", file=sys.stderr)
        return 1
    # In MASON's own file the test groups' names are apart from the credited ones.
    leave = set(plan.get("leave") or []) if args.run_json == listed else set()
    # Written before any build: the report is there for as long as the set runs.
    first = None if args.plan or prebuilt else ts.first_set(plan, groups, shards)
    def alone_commands():
        if not only:
            return []
        return build_commands(groups, shard, shards, prebuilt, skip | leave,
                              extra=["--test-threads", "1"], ran=only)

    cmds = build_commands(groups, shard, shards, prebuilt, skip | leave, ran=without)
    if args.plan:
        for c, _ in cmds + alone_commands():
            print(" ".join(c))
        return 0
    if prebuilt:
        bins = place_helpers(prebuilt, target_dir(groups))
        for g in groups:
            g["env"]["MASON_TEST_HELPERS_BUILT"] = "1"
            if bins:
                # Before the copies in the archive, whose `masond` lacks the test hooks.
                g["env"]["MASON_PREBUILT_BINS"] = bins
    conv, failed = Converter(), []
    if first and first.lines:
        if run_first(first, groups, conv) != 0:
            failed.append("the first list")
        done = " & ".join(f"({x})" for x in (ran_filter(conv.results), without) if x) or None
        cmds = build_commands(groups, shard, shards, prebuilt, skip | leave, ran=done)
    if first:
        first.write(True)
    for cmd, genv in cmds + alone_commands():
        e = dict(genv)
        e.setdefault("NO_COLOR", "1")
        if run_converted(cmd, e, conv) != 0:
            failed.append(" ".join(cmd[:4]))
    if skip:
        print(f"test-shard: {len(skip)} credited test(s) not run")
    doc_rc = 0
    root = os.getcwd()
    if shard == ts.fnv1a("doc-tests") % shards + 1:
        done = set()
        for g in groups:
            flags = doc_command(g, root)
            if flags is None or tuple(flags) in done:
                continue
            done.add(tuple(flags))
            rc = subprocess.call(flags, env=g["env"])
            doc_rc = doc_rc or rc
    red = conv.red + (1 if doc_rc else 0)
    # nextest prints no libtest summary; the daemon reads `test result:` lines to tell a run of
    # nothing from a run (rerun::ran_no_tests), so print one.
    print(f"test result: {'FAILED' if red else 'ok'}. {conv.passed + conv.flaky} passed; {conv.red} failed; "
          f"0 ignored; 0 measured; 0 filtered out; finished in 0.00s")
    print(f"test-shard: shard {shard} of {shards}: {len(conv.binaries)} executables, "
          f"{conv.passed + conv.red + conv.flaky} listed tests, 0 unmatched names, {red} failed"
          + (f", {conv.flaky} flaky" if conv.flaky else "") + (f", {conv.timed_out} timed out" if conv.timed_out else ""))
    return 1 if failed or doc_rc else 0


if __name__ == "__main__":
    sys.exit(main())
