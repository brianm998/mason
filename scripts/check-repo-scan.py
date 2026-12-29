#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The checks that read the whole source tree (#4317, decision 4051). Stdlib only, no cargo.

  python3 -I scripts/check-repo-scan.py [--root DIR] [--only NAME]

Runs every row of `.mason/repo-scan.txt` (`name | command | what it reads [| files it covers]`,
a command `builtin:X` is a check in this file) side by side, then the guard: a test or exit
script that walks the tree must be covered by a row or listed with a reason in
`.mason/repo-scan-exceptions.txt`, which may only gain no row. One `test NAME ... ok|FAILED`
line per check; a red says how to fix it.
"""
import concurrent.futures
import os
import re
import subprocess
import sys
import time

LIST = ".mason/repo-scan.txt"
EXCEPTIONS = ".mason/repo-scan-exceptions.txt"


class Red(Exception):
    pass


def read(root, rel):
    with open(os.path.join(root, rel), encoding="utf-8", errors="replace") as f:
        return f.read()


def walk(root, top, suffix=""):
    """Repository-relative paths of the files under `top`, sorted."""
    out = []
    for d, dirs, files in os.walk(os.path.join(root, top)):
        dirs[:] = [x for x in dirs if x not in (".git", "target")]
        for f in files:
            if f.endswith(suffix):
                out.append(os.path.relpath(os.path.join(d, f), root).replace(os.sep, "/"))
    return sorted(out)


def rows(text):
    """The non-empty, non-comment lines."""
    return [l.rstrip("\n") for l in text.splitlines() if l.strip() and not l.startswith("#")]


def pairs(root, rel):
    """`key<TAB>reason` rows; every row needs both and a key once."""
    out = {}
    for line in rows(read(root, rel)):
        key, _, why = line.partition("\t")
        if not why.strip():
            raise Red(f"{rel}: `{key}` has no reason (write `{key}<TAB>reason`)")
        if key in out:
            raise Red(f"{rel}: `{key}` is listed twice; delete one row")
        out[key] = why
    return out


# --- the checks moved here from cargo tests -------------------------------------------------


def standalone_targets(root):
    data = "crates/daemon/tests/standalone-targets.tsv"
    listed = set(pairs(root, data))
    top = os.path.join(root, "crates/daemon/tests")
    found = {f[:-3] for f in os.listdir(top) if f.endswith(".rs")}
    bad = [
        f"crates/daemon/tests/{n}.rs is not listed: move it to crates/daemon/tests/it/, or add to {data}:\n"
        f"  {n}\t<why it needs a process of its own>"
        for n in sorted(found - listed)
    ] + [f"{data} lists `{n}`, which is gone: delete the row" for n in sorted(listed - found)]
    if bad:
        raise Red("\n".join(bad))


def git_spawn(root):
    bad = []
    for f in walk(root, "crates/daemon/src", ".rs") + walk(root, "crates/landing/src", ".rs"):
        if f == "crates/landing/src/git.rs":
            continue
        prod = read(root, f).split("#[cfg(test)]")[0]
        for n, line in enumerate(prod.split("\n"), 1):
            if line.lstrip().startswith("//"):
                continue
            if 'Command::new("git")' in line or ("Command::new(" in line and "git::program()" in line):
                bad.append(f"{f}:{n}: {line.strip()}")
    if bad:
        raise Red("\n".join(bad) + "\nfix: spawn git through mason_landing::git::command_in")


def block(text, start):
    """The lines of the `const` that begins with `start`, up to its closing `];`."""
    i = text.find(start)
    if i < 0:
        raise Red(f"`{start}` not found")
    return text[i : text.find("\n];", i)]


def daemon_timers(root):
    config = "crates/daemon/src/config.rs"
    table = "crates/daemon/tests/it/test_timers.rs"
    fields, inside = set(), False
    for line in read(root, config).split("\n"):
        t = line.strip()
        if t.startswith("pub struct DaemonConfig"):
            inside = True
        elif inside and line.startswith("}"):
            break
        elif inside:
            m = re.match(r"pub (\w+): (?:Duration|Vec<Duration>),?$", t)
            if m:
                fields.add(m.group(1))
    names = re.findall(r'\(\s*"(\w+)",\s*\|c\|', block(read(root, table), "const TIMERS"))
    listed = set(names)
    bad = [
        f"{config}: timer field `{n}` is not classified: add to TIMERS in {table}:\n"
        f'    ("{n}", |c| vec![c.{n}]),\n'
        "  and lower it in Scratch::config, or list it in PRODUCTION_ON_PURPOSE with a reason"
        for n in sorted(fields - listed)
    ]
    bad += [f"{table}: TIMERS names `{n}`, which is gone: delete its row" for n in sorted(listed - fields)]
    if len(listed) != len(names):
        bad.append(f"{table}: a field is in TIMERS twice")
    if not fields:
        bad.append(f"{config}: no timer field of DaemonConfig was read")
    if bad:
        raise Red("\n".join(bad))


def windows(text):
    """The landing windows, in seconds, written as `window = "<n>s|m|h"` (quotes may be escaped)."""
    unit = {"s": 1, "m": 60, "h": 3600}
    return [int(n) * unit[u] for n, u in re.findall(r'window = \\*"(\d+)([smh])', text)]


def long_windows(root):
    data = "crates/daemon/tests/long-windows.tsv"
    listed = pairs(root, data)
    it = "crates/daemon/tests/it"
    long = {
        f.rsplit("/", 1)[1]
        for f in walk(root, it, ".rs")
        if f.count("/") == 4
        and not f.endswith("/test_timers.rs")
        and any(s > 5 for s in windows(read(root, f)))
    }
    bad = [
        f"{it}/{n} has a landing window over 5 s: lower it, or add to {data}:\n  {n}\t<reason>"
        for n in sorted(long - set(listed))
    ]
    bad += [
        f"{data} lists `{n}`, which has no window over 5 s any more (or is gone): delete the row"
        for n in sorted(set(listed) - long)
    ]
    if bad:
        raise Red("\n".join(bad))


# --- the table of text checks (docs/exit-scripts/lint.toml) ---------------------------------

ESCAPES = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\"}


def toml_value(v, where):
    if v in ("true", "false"):
        return v == "true"
    m = re.fullmatch(r"'([^']*)'\s*(#.*)?", v)
    if m:
        return m.group(1)
    m = re.fullmatch(r'"((?:[^"\\]|\\.)*)"\s*(#.*)?', v)
    if m:
        def esc(e):
            if e.group(1) not in ESCAPES:
                raise Red(f"{where}: unsupported escape \\{e.group(1)}")
            return ESCAPES[e.group(1)]

        return re.sub(r"\\(.)", esc, m.group(1))
    raise Red(f"{where}: cannot read the value {v!r} (one-line strings and booleans only)")


def parse_table(text, name):
    out = []
    for n, line in enumerate(text.split("\n"), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line == "[[row]]":
            out.append({})
            continue
        k, sep, v = line.partition("=")
        if not sep or not out:
            raise Red(f"{name}:{n}: not a row key: {line}")
        out[-1][k.strip()] = toml_value(v.strip(), f"{name}:{n}")
    return out


def glob_re(pattern):
    """`**` is any number of segments, `*` and `?` stay within one (protect::glob)."""
    out = ""
    segs = pattern.split("/")
    for i, s in enumerate(segs):
        last = i == len(segs) - 1
        if s == "**":
            out += ".*" if last else "(?:[^/]*/)*"
            continue
        out += "".join("[^/]*" if c == "*" else "[^/]" if c == "?" else re.escape(c) for c in s)
        out += "" if last else "/"
    return re.compile(out + r"\Z")


def lint_rows(root):
    name = "docs/exit-scripts/lint.toml"
    # The table is read from the base when the gates are given, as it_exit_lint does.
    gates = os.environ.get("MASON_GATES")
    base = gates if gates and os.path.isfile(os.path.join(gates, name)) else root
    table = parse_table(read(base, name), name)
    if not table:
        raise Red(f"{name}: no rows")
    bad, cache = [], {}
    for row in table:
        rid, pattern = row.get("id", "?"), row.get("glob", "")
        prefix = []
        for seg in pattern.split("/"):
            if "*" in seg or "?" in seg:
                break
            prefix.append(seg)
        if len(prefix) == len(pattern.split("/")):
            files = [pattern] if os.path.isfile(os.path.join(root, pattern)) else []
        else:
            top = "/".join(prefix) or "."
            if top not in cache:
                cache[top] = [f[2:] if f.startswith("./") else f for f in walk(root, top)]
            rx = glob_re(pattern)
            files = [f for f in cache[top] if rx.match(f)]
        if not files:
            bad.append(f"{rid}: glob {pattern} matches no file")
            continue

        def has(needle, f):
            text = read(root, f)
            return bool(re.search(needle, text)) if row.get("regex") else needle in text

        if "must_contain" in row:
            if not any(has(row["must_contain"], f) for f in files):
                bad.append(f"{rid}: none of {files[:5]} contains {row['must_contain']!r} ({row.get('reason', '')})")
        elif "must_not_contain" in row:
            for f in files:
                if has(row["must_not_contain"], f):
                    bad.append(f"{rid}: {f} contains {row['must_not_contain']!r} ({row.get('reason', '')})")
                    break
        elif row.get("file_exists") is not True:
            bad.append(f"{rid}: no must_contain, must_not_contain or file_exists")
    if bad:
        raise Red("\n".join(bad) + f"\nfix: restore what the row asks for, or change the row in {name}")


BUILTINS = {
    "standalone-targets": standalone_targets,
    "git-spawn": git_spawn,
    "daemon-timers": daemon_timers,
    "long-windows": long_windows,
    "lint-rows": lint_rows,
}

# --- the guard ------------------------------------------------------------------------------

DIRS = r"(?:crates|clients|scripts|docs|schemas|templates|prompts|\.mason|\.github)"
# A Rust test that walks directories or asks git, and reaches the checkout by more than the way to
# its own fixtures.
RUST_WALK = re.compile(r'read_dir\(|WalkDir|walkdir::|"ls-files"|"grep"')
RUST_ROOT = re.compile(r"CARGO_MANIFEST_DIR(?![^;]{0,120}fixtures)")
# A script that walks or recursively greps a directory of the repository.
SCRIPT_WALK = re.compile(
    r"(?:\bgrep\s+(?:-[a-zA-Z]*[rR][a-zA-Z]*|--recursive)\b.*(?<![\w$/}])" + DIRS + r"\b)"
    r"|(?:\bgit\s+(?:-C\s+\S+\s+)?(?:grep|ls-files)\b)"
    r"|(?:\bfind\s+(?:\./)?" + DIRS + r"[\s/])"
    r"|(?:os\.walk\(|\.rglob\()"
    r"|(?:glob\.glob\([\"']" + DIRS + r"/)"
    r"|(?:\bfor\s+\w+\s+in\s+" + DIRS + r"/[^;]*\*)"
    r"|(?:\b(?:ls|cat|grep)\b[^|;#]*(?<![\w$/}])" + DIRS + r"/[\w./-]*\*)"
)


def readers(root):
    """Every test and exit script that walks the tree."""
    out = []
    crates = os.path.join(root, "crates")
    for c in sorted(os.listdir(crates)) if os.path.isdir(crates) else []:
        for f in walk(root, f"crates/{c}/tests", ".rs"):
            text = read(root, f)
            if "/fixtures/" not in f and RUST_ROOT.search(text) and RUST_WALK.search(text):
                out.append(f)
    for f in walk(root, "scripts/exit"):
        if f.count("/") != 2 or not f.endswith((".sh", ".py")):
            continue
        if any(SCRIPT_WALK.search(l) for l in read(root, f).split("\n") if not l.lstrip().startswith("#")):
            out.append(f)
    return out


def entries(root):
    out = []
    for line in rows(read(root, LIST)):
        parts = [p.strip() for p in line.split(" | ")]
        if len(parts) not in (3, 4) or not all(parts):
            raise Red(f"{LIST}: not `name | command | what it reads [| files covered]`: {line}")
        name, command, _reads = parts[:3]
        covers = set(parts[3].split(",")) if len(parts) == 4 else set()
        covers |= set(re.findall(r"scripts/exit/[\w.-]+\.(?:sh|py)", command))
        out.append((name, command, {c.strip() for c in covers}))
    names = [e[0] for e in out]
    twice = sorted({n for n in names if names.count(n) > 1})
    if twice:
        raise Red(f"{LIST}: listed twice: {twice}")
    return out


def base_exceptions(root):
    """The exception paths at the base commit, or None when there is nothing to compare with."""

    def git(*args):
        o = subprocess.run(["git", "-C", root, *args], capture_output=True, text=True)
        return o.stdout if o.returncode == 0 else None

    for ref in ("origin/develop", "develop"):
        base = git("merge-base", "HEAD", ref)
        if base:
            old = git("show", f"{base.strip()}:{EXCEPTIONS}")
            return None if old is None else {l.partition("\t")[0] for l in rows(old)}
    print("repo-scan: no base branch here; the exception list was not compared with it")
    return None


def guard(root):
    listed = set()
    for _, _, covers in entries(root):
        listed |= covers
    excepted = set(pairs(root, EXCEPTIONS))
    bad = [
        f"{f} reads the tree and is not listed. Add to {LIST}:\n"
        f"  <name> | {'bash ' + f if f.endswith('.sh') else '<command that runs it without a build>'} | <what it reads> | {f}\n"
        f"or, if it cannot run in repo-scan, ask to add to {EXCEPTIONS}:\n  {f}\t<reason>"
        for f in readers(root)
        if f not in listed and f not in excepted
    ]
    old = base_exceptions(root)
    if old is not None:
        bad += [
            f"{EXCEPTIONS} gained `{f}`: the list may only shrink; add a row for it to {LIST} instead"
            for f in sorted(excepted - old)
        ]
    for f in sorted(excepted & listed):
        bad.append(f"{f} is both listed and excepted: delete its row from {EXCEPTIONS}")
    for f in sorted(excepted):
        if not os.path.exists(os.path.join(root, f)):
            print(f"repo-scan: note: {EXCEPTIONS} names {f}, which is gone: delete the row")
    if bad:
        raise Red("\n".join(bad))


# --- the runner -----------------------------------------------------------------------------


def run_one(root, name, command):
    """(name, failure text or None, seconds)."""
    began = time.monotonic()
    why = None
    try:
        if command.startswith("builtin:"):
            check = BUILTINS.get(command[len("builtin:") :])
            if check is None:
                raise Red(f"{LIST}: no builtin named {command}")
            check(root)
        else:
            gone = [s for s in re.findall(r"scripts/exit/[\w.-]+", command) if not os.path.exists(os.path.join(root, s))]
            if gone:
                print(f"repo-scan: note: {name}: {gone[0]} is gone; delete the row from {LIST}")
            else:
                # Text checks only: a script that would also build a client skips that part.
                env = dict(os.environ, MASON_SKIP_SWIFT="1", MASON_SKIP_COMPOSE="1")
                o = subprocess.run(
                    ["bash", "-c", command], cwd=root, env=env, capture_output=True, text=True, errors="replace", timeout=300
                )
                if o.returncode != 0:
                    tail = "\n".join((o.stdout + o.stderr).strip().split("\n")[-20:])
                    why = f"{tail}\nexit {o.returncode}; rerun: {command}"
    except Red as e:
        why = str(e)
    except Exception as e:  # a check that cannot run is red, never silently green
        why = f"the check could not run: {e!r}"
    return name, why, time.monotonic() - began


def main(argv):
    root = os.getcwd()
    if "--root" in argv:
        root = argv[argv.index("--root") + 1]
    only = argv[argv.index("--only") + 1] if "--only" in argv else None
    began = time.monotonic()
    try:
        todo = [(n, c) for n, c, _ in entries(root)]
    except (Red, OSError) as e:
        print(f"{e}\ntest repo-scan::list ... FAILED")
        return 1
    if only in (None, "unlisted-readers"):
        todo.append(("unlisted-readers", None))
    if only:
        todo = [t for t in todo if t[0] == only]
    failed = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        futures = [
            pool.submit(run_one, root, n, c) for n, c in todo if c is not None
        ]
        results = [f.result() for f in futures]
    for n, c in todo:
        if c is None:
            start = time.monotonic()
            try:
                guard(root)
                results.append((n, None, time.monotonic() - start))
            except (Red, OSError) as e:
                results.append((n, str(e), time.monotonic() - start))
    for name, why, seconds in results:
        if why is None:
            print(f"test repo-scan::{name} ... ok")
        else:
            failed += 1
            print(f"---- repo-scan::{name} ({seconds:.1f}s)\n{why}\ntest repo-scan::{name} ... FAILED")
    slow = ", ".join(f"{n} {s:.0f}s" for n, _, s in sorted(results, key=lambda r: -r[2])[:3])
    print(f"repo-scan: {len(results)} checks, {failed} failed, {time.monotonic() - began:.0f}s (slowest: {slow})")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
