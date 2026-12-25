#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Census of scripts/exit/s*.sh (#2419). Stdlib only; run with `python3 -I`.

  python3 -I docs/exit-scripts/exit-census.py [--root DIR] [--out FILE]
  python3 -I docs/exit-scripts/exit-census.py --self-test

A regex classifier, not a judgement of each file. A row it cannot decide is class cargo+text
with the note `undecided`; those are checked by hand (see docs/stages/s2545.md).
"""
import os
import re
import sys
import tempfile

CLASSES = ["text-lint", "cargo-manifest", "cargo+text", "e2e", "wrapper", "dead"]
COLS = ["script", "class", "cargo_tests_named", "strings_checked", "uses_sleep",
        "weight_measured", "duplicate_of", "notes"]

CARGO = re.compile(r"\bcargo\s+(?:\+\S+\s+)?(test|nextest)\b")
HELPER = re.compile(r"^(run|run10|need|t)\s+\S")  # a local function wrapping cargo test
GATE = re.compile(r"^(bash\s+(-n\s+)?scripts/(check-|tests/|run-exit)|bash\s+-n\s+|cargo\s+(fmt|clippy|check)\b|"
                  r"actionlint\b)")
SCRIPT_REF = re.compile(r"\bs\d+(?:-[a-z]+)?\.sh\b")
E2E = re.compile(
    r"target/(?:debug|release)/|\bmasond\b|\bgit\s+init\b|\bgit\s+clone\b|\bcurl\b|\bmktemp\b"
    r"|\bnc\b|\bssh\b|\bpython3?\b|\buv\b|\bswift\b|\bxcodebuild\b|\bcargo\s+(?:run|build)\b"
    r"|\bgh\b|\bdocker\b|\bnpm\b|\bgradle|\bcodesign\b")
TEXT = re.compile(r"\b(grep|egrep|fgrep|rg|test|diff|cmp|awk|sed|wc|head|tail|cat|ls|find|sort|"
                  r"jq|tr|cut)\b|\[\[?\s|^\s*!\s")
TRIVIAL = re.compile(r"^(set\b|cd\b|echo\b|printf\b|exit\b|true\b|:|trap\b|root=|ROOT=|"
                     r"export\b|unset\b|source\b|\.\s|if\b|fi\b|then\b|else\b|elif\b|for\b|do\b|done\b|"
                     r"while\b|local\b|\}|\w+\(\)|\w+=|shift\b|return\b|case\b|esac\b|;;|\w+\)\s)")


def logical_lines(text):
    """Non-comment lines with continuations joined; heredoc bodies dropped."""
    out, cur, heredoc = [], "", None
    for raw in text.splitlines():
        if heredoc is not None:
            if raw.strip() == heredoc:
                heredoc = None
            continue
        s = raw.strip()
        if not s or s.startswith("#"):
            continue
        cur += (" " if cur else "") + s.rstrip("\\").strip()
        if s.endswith(("\\", "&&", "||", "|")):
            continue
        m = re.search(r"<<-?\s*['\"]?(\w+)['\"]?", cur)
        if m:
            heredoc = m.group(1)
        out.append(cur)
        cur = ""
    if cur:
        out.append(cur)
    return out


def weights(root):
    w = {}
    p = os.path.join(root, "scripts/exit/weights.txt")
    if os.path.exists(p):
        for l in open(p, encoding="utf-8"):
            f = l.split()
            if len(f) == 2 and f[1].isdigit():
                w[f[0]] = int(f[1])
    return w


def strings_of(line):
    found = []
    for m in re.finditer(r"\bgrep\b[^|;&]*?(?:'([^']*)'|\"([^\"]*)\")", line):
        found.append(m.group(1) or m.group(2))
    return found


def classify(name, text, wts):
    lines = logical_lines(text)
    cargo, strings, other, gates = [], [], [], []
    helper = False
    runs_scripts = e2e = sleeps = False
    for l in lines:
        if re.search(r"\bsleep\b", l):
            sleeps = True
        if HELPER.match(l):
            cargo.append(re.sub(r"\s+", " ", l)[:120])
            helper = True
            continue
        if GATE.match(l):
            gates.append(l[:80])
            continue
        if CARGO.search(l):
            m = re.search(r"cargo\s+(?:\+\S+\s+)?(?:test|nextest\s+run)\s*(.*)", l)
            args = (m.group(1) if m else "").replace("-q ", "").strip()
            cargo.append(re.sub(r"\s+", " ", args)[:120])
            continue
        if SCRIPT_REF.search(l) and re.search(r"\b(bash|sh)\s+\S*scripts/|\./s\d+", l):
            runs_scripts = True
            continue
        if TRIVIAL.match(l) and not E2E.search(l):
            continue
        if E2E.search(l):
            e2e = True
        strings += strings_of(l)
        other.append(l)
    notes = []
    head = text.split("set -", 1)[0]
    mark = "mason: cargo-only" in head
    if mark:
        notes.append("marked cargo-only")
    if "docs/stages" in text:
        notes.append("mentions docs/stages")
    if "MASON_TESTS_ALREADY_RAN" in text:
        notes.append("tests MASON_TESTS_ALREADY_RAN")
    if re.search(r"(source|\.)\s+\S*scripts/lib/", text):
        notes.append("sources scripts/lib")
    texty = all(TEXT.search(o) for o in other)
    if helper:
        notes.append("cargo via helper function")
    if gates:
        notes.append("calls repo gate: " + gates[0])
    if not (cargo or other or runs_scripts or gates):
        cls = "dead"
    elif gates and not (cargo or other or runs_scripts) and not e2e:
        cls = "wrapper"
    elif e2e:
        cls = "e2e"
    elif runs_scripts and not cargo:
        cls = "wrapper"
        if other and not texty:
            cls = "cargo+text"
            notes.append("undecided")
    elif cargo and not other and not runs_scripts:
        cls = "cargo-manifest"
    elif cargo and (other or runs_scripts):
        cls = "cargo+text"
        if not texty or runs_scripts:
            notes.append("undecided")
    elif other and texty:
        cls = "text-lint"
    else:
        cls = "cargo+text"
        notes.append("undecided")
    stem = name[:-3]
    wm = "y:%d" % wts[stem] if stem in wts else "n"
    dup = "cargo suite (cargo-only.sh)" if cls == "cargo-manifest" and mark else ""
    return {"script": name, "class": cls, "cargo_tests_named": " ;; ".join(cargo),
            "strings_checked": " ;; ".join(strings[:8]), "uses_sleep": "y" if sleeps else "n",
            "weight_measured": wm, "duplicate_of": dup, "notes": "; ".join(notes)}


# Rows the regexes could not decide, read by hand (#2419). Anything not listed keeps cargo+text.
HAND = {
    "s01.sh": "e2e", "s1061.sh": "e2e", "s1413-real.sh": "e2e",
    "s1669.sh": "e2e", "s2239.sh": "e2e", "s26-manual.sh": "e2e", "s720.sh": "e2e",
}


# Rows the regexes read as text or wrapper that start real programs, or are manual checklists on
# real devices (#3751, s3729). They outrank the regexes.
RECLASSIFIED = dict.fromkeys(
    ["s160-manual.sh", "s1208.sh", "s720.sh", "s25-manual.sh", "s2719.sh", "s450.sh", "s469-real.sh",
     "s704.sh", "s79-manual.sh"], "e2e")


def kept(root):
    """Classes of the scripts #3790 kept, read by hand: the regexes call them cargo-manifest."""
    p = os.path.join(root, "docs/exit-scripts/kept-cargo-manifest.tsv")
    if not os.path.exists(p):
        return {}
    with open(p, encoding="utf-8") as f:
        rows = [l.split("\t") for l in f.read().splitlines() if l.startswith("s")]
    return {r[0]: r[1] for r in rows if r[0].endswith(".sh")}


def census(root):
    d = os.path.join(root, "scripts/exit")
    by_hand = kept(root)
    wts = weights(root)
    rows = []
    for n in sorted(os.listdir(d)):
        if re.fullmatch(r"s\d+.*\.sh", n):
            with open(os.path.join(d, n), encoding="utf-8", errors="replace") as f:
                r = classify(n, f.read(), wts)
            if "undecided" in r["notes"]:
                r["class"] = HAND.get(n, "cargo+text")
                r["notes"] = r["notes"].replace("undecided", "hand-checked")
            r["class"] = by_hand.get(n, r["class"])
            r["class"] = RECLASSIFIED.get(n, r["class"])
            rows.append(r)
    return rows


def tsv(rows):
    def clean(v):
        return re.sub(r"[\t\r\n]+", " ", v).strip() or "-"
    lines = ["\t".join(COLS)]
    lines += ["\t".join(clean(r[c]) for c in COLS) for r in rows]
    return "\n".join(lines) + "\n"


FIXTURES = {
    "s1.sh": ("text-lint", "set -e\ncd x\ngrep -q 'foo' docs/a.md\ntest -f docs/b.md\n"),
    "s2.sh": ("cargo-manifest",
              "# mason: cargo-only\nset -e\ncargo test -q -p mason-core --lib -- x::\n"),
    "s3.sh": ("cargo+text", "set -e\ncargo test -q -p mason-core --lib\ngrep -q 'bar' a.rs\n"),
    "s4.sh": ("e2e", "set -e\nd=$(mktemp -d)\ngit init \"$d\"\ntarget/debug/mason --help\n"),
    "s5.sh": ("wrapper", "set -e\nbash scripts/exit/s1.sh\nbash scripts/exit/s2.sh\n"),
    "s6.sh": ("dead", "set -e\necho passed\nexit 0\n"),
}


def self_test():
    with tempfile.TemporaryDirectory() as t:
        os.makedirs(os.path.join(t, "scripts/exit"))
        for n, (_, body) in FIXTURES.items():
            with open(os.path.join(t, "scripts/exit", n), "w") as f:
                f.write("#!/usr/bin/env bash\n" + body)
        got = {r["script"]: r["class"] for r in census(t)}
    bad = {n: (c, got.get(n)) for n, (c, _) in FIXTURES.items() if got.get(n) != c}
    if bad or set(got.values()) != set(CLASSES):
        print("self-test FAIL", bad, got)
        return 1
    print("self-test OK")
    return 0


def main(argv):
    if "--self-test" in argv:
        return self_test()
    root = argv[argv.index("--root") + 1] if "--root" in argv else "."
    out = argv[argv.index("--out") + 1] if "--out" in argv else None
    text = tsv(census(root))
    if out:
        with open(out, "w", encoding="utf-8") as f:
            f.write(text)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
