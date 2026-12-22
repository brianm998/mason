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
"""

import argparse
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys

# Equal to the version in scripts/install-nextest.sh.
NEXTEST_VERSION = "0.9.100"
ARCHIVE = "tests.tar.zst"
HELPERS = "helpers"
# The helper executables the daemon's and the adapters' tests start (scripts/build-test-helpers.sh).
HELPER_BINS = ["masond", "mason", "step-host", "mason-mcp", "fake-claude", "fake-codex",
               "fake-github", "fake-opencode"]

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
    seconds`. One result per name."""

    def __init__(self):
        self.done = {}      # name -> True once its result line is out
        self.failed = {}    # name -> (seconds, kind) of the last failed attempt, not yet reported
        self.attempts = {}  # (binary, name) -> how many attempts nextest gives it, once it retries
        self.binaries = set()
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
        if self.done.get(name):
            return []
        if running:
            return [f"test {name} has been running for over {int(secs_f)} seconds"]
        if kind not in PASSED and not kind.startswith("FLAKY"):
            if attempt and int(attempt) != self.attempts.get((binary, name)):
                self.failed[name] = (secs_f, kind)
                return []
            return self._red(name, secs_f, kind)
        self.done[name] = True
        prior = self.failed.pop(name, None)
        if prior is not None or kind.startswith("FLAKY") or (attempt and int(attempt) > 1):
            self.flaky += 1
            first = prior[0] if prior else secs_f
            return [f"test {name} ... FAILED <{first:.3f}s>",
                    f"test-shard: rerun in place: {name}: ok",
                    f"test-shard: flaky: {name} passed on a retry"]
        self.passed += 1
        return [f"test {name} ... ok <{secs_f:.3f}s>"]

    def _red(self, name, secs, kind):
        self.done[name] = True
        self.failed.pop(name, None)
        self.red += 1
        out = []
        if kind in TIMED_OUT:
            self.timed_out += 1
            out += [f"test {name} has been running for over {int(secs)} seconds",
                    f"test-shard: timed out: {name}"]
        out.append(f"test {name} ... FAILED <{secs:.3f}s>")
        return out

    def finish(self):
        """A test whose attempts all failed and whose final line never came is red."""
        out = []
        for name, (secs, kind) in list(self.failed.items()):
            out += self._red(name, secs, kind)
        self.failed.clear()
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
    archive mode cargo's own selection flags are not accepted by nextest, so they become a filterset."""
    flags = list(group["flags"])
    flags = flags[flags.index("test") + 1:] if "test" in flags else flags
    words, i = [], 0
    pkgs, bins, kinds = [], [], []
    while i < len(flags):
        f = flags[i]
        nxt = flags[i + 1] if i + 1 < len(flags) else None
        if f == "--config" and nxt is not None:
            i += 2
            continue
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
    keep = [w for w in words if w not in ("--workspace", "--all", "--lib", "--bins", "--tests", "--all-targets")
            and not (w.startswith("-") and w.split("=")[0] in ("-p", "--package", "--test", "--bin", "--exclude"))]
    # Only flags with no value are kept (the values of -p/--test/--bin went into the filterset).
    keep = [w for w in keep if w.startswith("-")]
    return keep, " & ".join(parts) or None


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


def exact_filter(names):
    """A filterset for names given with `--exact`: a test whose name is the given one, or ends in
    `::` and it. `run_check` scopes by a bare fn name, a rerun gives the module path; libtest's
    `--exact` would match only the full path, so a bare name would select nothing."""
    alts = [f"test(/(^|::){re.escape(n).replace('/', chr(92) + '/')}$/)" for n in names]
    return " | ".join(alts)


def skip_filter(skip):
    if not skip:
        return None
    return "not (" + " | ".join(f"test(={n})" for n in sorted(skip)) + ")"


def build_commands(groups, shard, shards, archive_dir=None, skip=None, extra=()):
    """The `cargo nextest run` commands, one per group, as argument lists."""
    cmds = []
    archive = os.path.join(archive_dir, ARCHIVE) if archive_dir else None
    for g in groups:
        if g["doc_only"]:
            continue
        words, selector = nextest_filters(g, archive is not None)
        cmd = ["cargo", "nextest", "run", "--no-fail-fast", "--color", "never"] + list(extra)
        if archive:
            cmd += ["--archive-file", archive, "--workspace-remap", os.getcwd()]
        cmd += words
        exact_names = g["exact"] and g["wanted"]
        exprs = [e for e in (selector, skip_filter(skip), exact_filter(g["wanted"]) if exact_names else None) if e]
        if exprs:
            cmd += ["-E", " & ".join(f"({e})" for e in exprs)]
        if shards > 1:
            cmd += ["--partition", f"hash:{shard}/{shards}"]
        cmd += list(g["filters"])
        if not exact_names:
            cmd += list(g["wanted"])
        cmds.append((cmd, g["env"]))
    return cmds


def archive_command(archive_dir):
    return ["cargo", "nextest", "archive", "--workspace", "--all-targets",
            "--archive-file", os.path.join(archive_dir, ARCHIVE)]


def helper_dir(env):
    t = env.get("CARGO_TARGET_DIR") or os.path.join(os.path.expanduser("~"), ".cache", "mason-target",
                                                   os.path.basename(os.getcwd()))
    return os.path.join(t, "debug")


def emit_archive(out, env):
    """Build once: the helper binaries, then the archive of every test binary. The helpers are
    shipped in `out/helpers/` beside the archive (masond carries the `test-config` feature, which
    the archive's own build does not)."""
    os.makedirs(out, exist_ok=True)
    gates = env.get("MASON_GATES", ".")
    rc = subprocess.call(["bash", os.path.join(gates, "scripts", "build-test-helpers.sh"), "--workspace"], env=env)
    if rc != 0:
        return rc
    rc = subprocess.call(archive_command(out), env=env)
    if rc != 0:
        return rc
    hd = os.path.join(out, HELPERS)
    os.makedirs(hd, exist_ok=True)
    src = helper_dir(env)
    for n in HELPER_BINS:
        p = os.path.join(src, n)
        if os.path.exists(p):
            shutil.copy2(p, os.path.join(hd, n))
    print(f"nextest-run: archived the tests and {len(os.listdir(hd))} helpers to {out}")
    return 0


def place_helpers(prebuilt, env):
    """Put the shipped helper binaries where the tests look for them (the suite's target dir)."""
    src = os.path.join(prebuilt, HELPERS)
    if not os.path.isdir(src):
        return 0
    dst = helper_dir(env)
    os.makedirs(dst, exist_ok=True)
    n = 0
    for name in os.listdir(src):
        shutil.copy2(os.path.join(src, name), os.path.join(dst, name))
        n += 1
    return n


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


def run_converted(cmd, env, conv):
    p = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    convert_stream(p.stdout, sys.stdout, conv)
    return p.wait()


def main():
    ap = argparse.ArgumentParser(usage="nextest-run.py [--shard K] [--shards N] -- <cargo test command>")
    ap.add_argument("--run-json", default=".mason/run.json")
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
    if not args.plan and not args.emit_manifest and not args.prebuilt and not nextest_installed():
        # A machine without the pinned nextest (a node not yet set up, docs/nodes.md) runs the
        # libtest engine instead of printing nothing: a run of no tests reads as red, and the
        # scoped checks of the change that adds nextest could not run at all.
        print("nextest-run: cargo-nextest is not installed here (scripts/install-nextest.sh); "
              "running the libtest engine of scripts/test-shard.py", file=sys.stderr)
        env = dict(os.environ)
        env.pop("MASON_TEST_ENGINE", None)
        here = os.path.dirname(os.path.abspath(__file__))
        rest = sys.argv[1:]
        os.execve(sys.executable, [sys.executable, "-I", os.path.join(here, "test-shard.py")] + rest, env)
    ts = _load_shard_helpers()
    plan = {}
    try:
        with open(args.run_json, encoding="utf-8") as f:
            plan = json.load(f)
    except (OSError, ValueError):
        pass
    groups = [ts.parse_group(strip_config(w)) for w in ts.split_groups(words)]
    env = groups[0]["env"]
    if args.emit_manifest:
        return emit_archive(args.emit_manifest, env)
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
    cmds = build_commands(groups, shard, shards, prebuilt, skip)
    if args.plan:
        for c, _ in cmds:
            print(" ".join(c))
        return 0
    if prebuilt:
        env["MASON_TEST_HELPERS_BUILT"] = "1"
        place_helpers(prebuilt, env)
    conv, failed = Converter(), []
    for cmd, genv in cmds:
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
