#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Rerun only the failed and world-starved tests of a saved `cargo test` log.

    python3 -I scripts/rerun-failed.py [LOG] [--run] [--skip PAT]... [--extra 'ARGS'] [--threads N]

Reads LOG (or stdin), finds each test binary section ("Running tests/it/main.rs (...)"),
collects the tests that FAILED in it plus those named in `mason-world-timeout <ms> <test>
held by: ...` lines, and prints one command per cargo target:

    cargo test -p <pkg> <--lib|--bin N|--test N|--doc> [EXTRA] -- --exact <names...>

With --run the commands are run (from the repo root) and the exit status is non-zero if any
failed. Never rerun the whole workspace to check a few failures.
"""
import argparse
import os
import re
import shlex
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CHUNK = 100
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
RUNNING = re.compile(r"^\s*Running (unittests )?(\S+) \((\S+?)\)\s*$")
DOCTESTS = re.compile(r"^\s*Doc-tests (\S+)\s*$")
FAILED = re.compile(r"^test (.+?) \.\.\. FAILED")
WORLD = re.compile(r"^mason-world-timeout \d+ (\S+) held by:")


def norm(s):
    return s.replace("-", "_")


def workspace_packages(root=ROOT):
    """{crate dir name: package name} from crates/*/Cargo.toml."""
    out = {}
    crates = os.path.join(root, "crates")
    if not os.path.isdir(crates):
        return out
    for d in sorted(os.listdir(crates)):
        try:
            with open(os.path.join(crates, d, "Cargo.toml"), encoding="utf-8") as f:
                text = f.read()
        except OSError:
            continue
        section = None
        for line in text.splitlines():
            s = line.strip()
            if s.startswith("["):
                section = s
            elif section == "[package]":
                m = re.match(r'name\s*=\s*"([^"]+)"', s)
                if m:
                    out[d] = m.group(1)
                    break
    return out


def dep_name(binpath):
    """target/debug/deps/mason_core-0123abcd -> mason_core"""
    return re.sub(r"-[0-9a-f]{8,}$", "", os.path.basename(binpath))


def find_package(path, dep, pkgs):
    m = re.match(r"(?:\./)?crates/([^/]+)/(.*)$", path)
    if m and m.group(1) in pkgs:
        return pkgs[m.group(1)], m.group(2)
    rel = path
    # No crates/<dir>/ prefix: a path relative to the package. Only a lib/bin can be
    # recovered, from the binary name.
    for p in pkgs.values():
        if norm(p) == dep:
            return p, rel
    return None, rel


def target_for(rel, dep, pkg, unit):
    """Cargo target flags for a section, or None if unrecognised."""
    if unit:
        if rel == "src/lib.rs":
            return ["--lib"]
        if rel == "src/main.rs":
            return ["--bin", pkg if norm(pkg) == dep else dep]
        m = re.match(r"src/bin/([^/]+?)(?:\.rs|/main\.rs)$", rel)
        if m:
            return ["--bin", m.group(1)]
        return None
    m = re.match(r"tests/([^/]+)\.rs$", rel) or re.match(r"tests/([^/]+)/main\.rs$", rel)
    if m:
        return ["--test", m.group(1)]
    return None


def parse(lines, pkgs):
    """-> (ordered {(pkg, target tuple): [names]}, [warnings])."""
    groups, warns = {}, []
    cur = None  # key of the current section, or None
    sections = {}  # key -> names, kept in first-seen order

    def add(key, name):
        names = groups.setdefault(key, [])
        if name not in names:
            names.append(name)

    pending_world = []
    for raw in lines:
        line = ANSI.sub("", raw.rstrip("\n"))
        m = RUNNING.match(line)
        d = DOCTESTS.match(line)
        if m:
            unit, path, binpath = bool(m.group(1)), m.group(2), m.group(3)
            dep = dep_name(binpath)
            pkg, rel = find_package(path, dep, pkgs)
            tgt = target_for(rel, dep, pkg, unit) if pkg else None
            if tgt is None:
                warns.append(f"cannot map section {path} ({binpath}) to a cargo target")
                cur = None
            else:
                cur = (pkg, tuple(tgt))
            continue
        if d:
            pkg = next((p for p in pkgs.values() if norm(p) == d.group(1)), None)
            cur = (pkg, ("--doc",)) if pkg else None
            if pkg is None:
                warns.append(f"cannot map doc-tests of {d.group(1)} to a package")
            continue
        m = FAILED.match(line)
        if m and cur:
            add(cur, re.sub(r" - should panic$", "", m.group(1)))
            continue
        m = WORLD.match(line)
        if m:
            # The log line does not say which binary; attribute it to the section it
            # appears in (the test binary prints it while running).
            if cur:
                add(cur, m.group(1))
            else:
                warns.append(f"world-timeout line outside a mapped section: {m.group(1)}")
    return groups, warns


def commands(groups, skips, extra, threads):
    cmds = []
    for (pkg, tgt), names in groups.items():
        for i in range(0, len(names), CHUNK):
            chunk = names[i:i + CHUNK]
            argv = ["cargo", "test", "-p", pkg, *tgt, *extra, "--", "--exact", *chunk]
            for s in skips:
                argv += ["--skip", s]
            if threads:
                argv += ["--test-threads", str(threads)]
            cmds.append(((pkg, tgt, len(chunk)), argv))
    return cmds


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("log", nargs="?", help="saved cargo test log (default: stdin)")
    ap.add_argument("--run", action="store_true", help="run the commands instead of printing them")
    ap.add_argument("--skip", action="append", default=[], metavar="PAT", help="passed through as --skip")
    ap.add_argument("--extra", default="", help="extra cargo args placed before `--`, e.g. a --config runner")
    ap.add_argument("--threads", type=int, help="--test-threads N")
    a = ap.parse_args(argv)
    if a.log and a.log != "-":
        with open(a.log, encoding="utf-8", errors="replace") as f:
            lines = f.readlines()
    else:
        lines = sys.stdin.readlines()
    groups, warns = parse(lines, workspace_packages())
    for w in warns:
        print(f"warning: {w}", file=sys.stderr)
    cmds = commands(groups, a.skip, shlex.split(a.extra), a.threads)
    if not cmds:
        print("no failed or world-starved tests found", file=sys.stderr)
        return 0
    if not a.run:
        for _, argv in cmds:
            print(" ".join(shlex.quote(x) for x in argv))
        return 0
    bad = 0
    for (pkg, tgt, n), argv in cmds:
        print("+ " + " ".join(shlex.quote(x) for x in argv), flush=True)
        rc = subprocess.call(argv, cwd=ROOT)
        print(f"{'ok' if rc == 0 else 'FAIL'} {pkg} {' '.join(tgt)}: {n} test(s)", flush=True)
        bad |= rc != 0
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
