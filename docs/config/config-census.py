#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Census of config keys and environment variables (#2424). Stdlib only; run with `python3 -I`.

The `read at` column lists files, never lines (production files first, then tests, each once,
joined by ", "); a row changes only when a name, its kind, its files or its text change.

  python3 -I docs/config/config-census.py [--root DIR] [--out FILE]   write docs/config/census.tsv
  python3 -I docs/config/config-census.py --check [--root DIR]         exit 1 if a name has no row or no reason
  python3 -I docs/config/config-census.py --self-test

Rows: every `pub` field of every `pub struct` in crates/daemon/src/config.rs (name
`Struct.field`), and every distinct environment-variable name that starts with the project prefix
found in a .rs, .sh, .py, .yml, .yaml or .toml file. A regex scan, not a judgement: columns
`affects` and `proposal` come from a keyword guess unless HAND below overrides the row, and every
HAND row says "checked by hand" in its stated reason. Nothing here changes behaviour.
"""
import os
import re
import subprocess
import sys

COLS = ["name", "kind", "read at", "set by", "default", "affects", "stated reason", "proposal"]
PREFIX = "MASON" + "_"
VAR = re.compile(PREFIX + r"[A-Z0-9_]+")
EXTS = (".rs", ".sh", ".py", ".yml", ".yaml", ".toml")
SKIP_DIRS = {".git", "target", "node_modules", ".build", ".claude", "__pycache__", "worktrees"}
SKIP_PREFIX = ("docs/config/",)  # this script and its fixtures name variables on purpose
CONFIG_RS = "crates/daemon/src/config.rs"

# Rows checked by hand: name -> (affects, stated reason, proposal). The reason keeps the doc
# comment's gist and ends "checked by hand" so the count in docs/config/plan.md can be grepped.
HAND = {
    PREFIX + "CPU_FILE": ("gate", "replaces the CPU reading of the compile gate (config.rs doc comment); checked by hand", "make test-only"),
    PREFIX + "DISK_FILE": ("gate", "replaces the free-disk reading of the disk floor (config.rs doc comment); checked by hand", "make test-only"),
    PREFIX + "DISK_EVERY_MS": ("gate", "sets how often the volume is read, for an exit script (config.rs doc comment); checked by hand", "make test-only"),
    PREFIX + "HOST_GRACE_MS": ("gate", "shortens the host grace period before a host counts as lost; checked by hand", "make test-only"),
    PREFIX + "LAUNCH_FROZEN_MS": ("gate", "shortens the launching time before `launch-frozen` is raised; checked by hand", "make test-only"),
    PREFIX + "ADHOC_EXIT_START": ("gate", "starts an ad-hoc exit run earlier; checked by hand", "make test-only"),
    PREFIX + "TEST_MIN_WAIT_S": ("test hook", "minimum wait of a test step; checked by hand", "make test-only"),
    PREFIX + "GRANT_WAIT_TOKEN": ("test hook", "names a token variable that grant_wait.rs hands to a GitHub client whose HTTP is stubbed, so no request is ever sent; checked by hand", "keep"),
    PREFIX + "SHORT_GRANT_TOKEN": ("test hook", "names the token variable short_grant_fallback.rs puts in a remote_runs config so the fallback test reaches a fake GitHub API; a test-only credential name no typed default can hold; checked by hand", "keep"),
    PREFIX + "TEST_GHA_RECONCILE_TOKEN": ("test hook", "names the token variable gha_reconcile.rs gives its fake GitHub API, so the reconcile test needs no real token; checked by hand", "keep"),
    PREFIX + "TESTING_PAUSE_REMIND_S": ("test hook", "seconds between the spoken reminders of a testing pause, so an exit test need not wait 3 h (testing_pause.rs doc comment); checked by hand", "make test-only"),
    PREFIX + "WORLD_PHASES": ("test hook", "turns on the per-phase timing lines of the test world, for diagnosing a slow test (tests/support doc comment); checked by hand", "make test-only"),
    PREFIX + "COVMAP_TEST_LIMIT_SECS": ("test hook", "lowers the per-test limit of a coverage-map run so an exit test can hit it quickly (covmap.rs doc comment); checked by hand", "make test-only"),
    PREFIX + "NODE_CLI": ("path", "names the CLI a node run uses, \"for tests\" (node_run.rs doc comment); checked by hand", "make test-only"),
    PREFIX + "NO_OPEN": ("test hook", "stops `init` opening the monitor; set by tests and an exit script only; checked by hand", "make test-only"),
    PREFIX + "GIT": ("path", "overrides the git program landing runs (git.rs doc comment); set by one test only; checked by hand", "make test-only"),
    PREFIX + "AS": ("trust", "CLI identity sent with a request, beside the `x-mason-as` header review section A says must stop being authority; read in crates/cli; checked by hand", "merge into the principal of P2's plan"),
    PREFIX + "CARGO_MANIFEST": ("gate", "names the cargo manifest file `cargo-only.sh manifest` reads, so a scratch repository in a test is checked against its own rows (#2882); checked by hand", "make test-only"),
    PREFIX + "CARGO_MANIFEST_RETIRED": ("gate", "names the list of deleted scripts whose manifest rows still run, for the same scratch repositories (#2882); checked by hand", "make test-only"),
    PREFIX + "RUN_JSON": ("path", "set by the daemon for a landing run on this Mac: the file of test names it leaves out (decision 4647); checked by hand", "keep"),
    PREFIX + "TESTS_ALREADY_RAN": ("gate", "set by the daemon for a child so a step does not run the tests twice; a step that sets it skips tests; checked by hand", "keep"),
    PREFIX + "NO_UNHELD_PUSH_TOKEN": ("test hook", "names the token variable gha_no_unheld_push.rs gives the GitHub client to prove a push with no runner units is refused (#3116); a test-only credential name no typed default can hold; checked by hand", "keep"),
    PREFIX + "SLOT_KEY": ("path", "names the node slot a landing batch's checks reuse, `landing-batch-<n>`, sent by the coordinator so they land on the slot that built the batch (s3244); the batch number exists only at run time, so no typed default can hold it; checked by hand", "keep"),
    PREFIX + "TASK": ("trust", "set by the daemon for an agent; shims (xcodebuild, caffeinate) key on it; a step that unsets it escapes the shims; checked by hand", "keep"),
    PREFIX + "GITHUB_TOKEN": ("trust", "credential for GitHub calls; never to reach a step's environment; checked by hand", "keep"),
    PREFIX + "NODE_SECURITY_BIN": ("test hook", "a test's own `security` program for the node signing-keychain check (node_doctor.rs doc comment); checked by hand", "make test-only"),
    PREFIX + "NODE_SESSION": ("test hook", "fakes the launchd session kind (daemon or Aqua) in the node signing check; set by the s2596 exit test only; checked by hand", "make test-only"),
    PREFIX + "NODE_SIGNING_PASS_FILE": ("path", "overrides where the node reads the signing-keychain password; read in production code, a step that sets it redirects the unlock; checked by hand", "make test-only"),
    PREFIX + "TEST_HOLD_BEFORE_FINISH": ("test hook", "landing batch waits before its final row while the named file exists (landing.rs doc comment, #2597); unset in production; checked by hand", "make test-only"),
    PREFIX + "APP_STORE": ("build", "Swift compilation condition excludes the self-updater from App Store builds (s2759); checked by hand", "keep"),
    PREFIX + "TEST_DAEMON_SAMPLES": ("test hook", "s2770 supplies a temporary log path for live daemon counts across test processes. Other runs skip sampling; checked by hand", "keep"),
    PREFIX + "CLAIM_DIR": ("test hook", "directory a world-slot test (tests/world_slots.rs) lets child processes claim a slot in; set by that test only; checked by hand", "keep"),
    PREFIX + "HOLD_DIR": ("test hook", "directory where a world-slot test (tests/world_slots.rs) holds a slot; set by that test only; checked by hand", "keep"),
    PREFIX + "HUNG_CHILD": ("test hook", "makes the child of a world-slot test hang so the max-hold kill can be shown; set by that test only; checked by hand", "keep"),
    PREFIX + "MAC_SIGN_IDENTITY": ("build", "macOS signing setting set per run by the TestFlight workflow; never read by the daemon; checked by hand", "keep"),
    PREFIX + "MAC_PROFILE_SPECIFIER": ("build", "macOS signing setting set per run by the TestFlight workflow; never read by the daemon; checked by hand", "keep"),
    PREFIX + "MAC_BUNDLE_ID": ("build", "macOS bundle id set per run by the TestFlight workflow; never read by the daemon; checked by hand", "keep"),
    PREFIX + "SNAPSHOT_EVERY": ("test hook", "how many events between store snapshots (crates/store/src/lib.rs); set by tests only, read in production code; checked by hand", "make test-only"),
    PREFIX + "T2663_TOKEN": ("test hook", "a test's own token name in the github_links test; not read in production; checked by hand", "keep"),
    PREFIX + "NO_UNHELD_PUSH_TOKEN": ("test hook", "a test's own token name in the gha_no_unheld_push test, handed to a fake GitHub client; not read in production; checked by hand", "keep"),
    PREFIX + "T2800_TOKEN": ("test hook", "a test's own token name in the landing_env_wait test; not read in production; checked by hand", "keep"),
    PREFIX + "SHORT_GRANT_TOKEN": ("test hook", "names the token variable short_grant_fallback.rs gives its fake GitHub client, so the fallback test needs no real token; checked by hand", "keep"),
    PREFIX + "WORKFLOW_TOKEN": ("test hook", "names the token variable workflow_approval.rs gives its fake GitHub client, so the workflow approval test needs no real token; checked by hand", "keep"),
    PREFIX + "SHORT_GRANT_TOKEN": ("test hook", "names the token variable short_grant_fallback.rs gives the fake GitHub remote of a fallback run, so the test needs no real token; no typed default can hold a credential name only a test sets; checked by hand", "keep"),
    PREFIX + "IOS_SIGN_STYLE": ("build", "iOS signing setting set per run by the TestFlight workflow; never read by the daemon; checked by hand", "keep"),
    PREFIX + "IOS_SIGN_IDENTITY": ("build", "iOS signing setting set per run by the TestFlight workflow; never read by the daemon; checked by hand", "keep"),
    PREFIX + "IOS_PROFILE_SPECIFIER": ("build", "iOS signing setting set per run by the TestFlight workflow; never read by the daemon; checked by hand", "keep"),
    PREFIX + "IOS_BUNDLE_ID": ("build", "iOS bundle id set per run by the TestFlight workflow; never read by the daemon; checked by hand", "keep"),
    PREFIX + "COVMAP": ("test hook", "turns on the coverage-map build; the covmap job sets it for child builds and tests/support reads it; checked by hand", "keep"),
    PREFIX + "COVMAP_BINS": ("test hook", "directory of the instrumented binaries the coverage job built, used by tests/support instead of a nested build; checked by hand", "keep"),
    PREFIX + "GRADLE_HOME": ("path", "Gradle user home for the Compose suites in .mason/mason.toml; a suite's shell command reads it, which no typed key reaches; checked by hand", "keep"),
    PREFIX + "SWIFT_SCRATCH": ("path", "SwiftPM scratch directory for the Swift suites in .mason/mason.toml; a suite's shell command reads it, which no typed key reaches; checked by hand", "keep"),
    PREFIX + "OWNER_SECRET": ("trust", "names the owner's secret, which must never be copied into a step's environment (runenv.rs); checked by hand", "keep"),
    PREFIX + "TESTING_PAUSE_SUGGEST_QUEUE": ("budget", "overrides the queue length at which a testing pause is suggested (testing_pause_suggest.rs thresholds); checked by hand", "keep"),
    PREFIX + "TESTING_PAUSE_SUGGEST_BATCH_S": ("budget", "overrides the batch age in seconds at which a testing pause is suggested (testing_pause_suggest.rs thresholds); checked by hand", "keep"),
    PREFIX + "CARGO_SHIM_LOG": ("path", "the exit-script runners' copy of MASON_CARGO_RUN_LOG that the cargo shim in cargo-only.sh answers `cargo test` calls from (#2867); checked by hand", "keep"),
    PREFIX + "CARGO_SHIM_DEPTH": ("guard", "how many cargo shims of cargo-only.sh are nested around this call; a shim run inside 8 others exits 127 instead of looping; set only by the shim (#3896)", "keep"),
    PREFIX + "CARGO_SHIM_COUNT": ("test hook", "file the cargo shim in cargo-only.sh appends a line to for each call it answered from the run log, so a test can count them (#2867); checked by hand", "keep"),
    PREFIX + "GIT_LAUNCH_CHILD_DIR": ("test hook", "names the directory the git launch budget test's child writes its traces to, so the child runs the scenarios under GIT_TRACE2_EVENT (git_launch_budget.rs); checked by hand", "make test-only"),
    PREFIX + "GIT_LAUNCH_ARGS": ("test hook", "when set, the git launch budget test prints each git command it counts (git_launch_budget.rs); checked by hand", "make test-only"),
}
HAND_PREFIX = {
    PREFIX + "CARGO_ONLY_": ("gate", "scripts/cargo-only.sh family; T2's manifest replaces cargo-only.sh; checked by hand", "retired by T2's plan"),
}
HAND_CONFIG = {
    "DiagnoseSwitch.apply_base_fixes": ("gate", "turns off the automatic fixes of a red base without a new build, so a typed default is not enough (config.rs DiagnoseSwitch); checked by hand", "keep"),
    "ProjectCfg.test_env": ("trust", "injects variables into every run's environment (config.rs ProjectCfg); checked by hand", "keep"),
}


def doc_before(lines, i):
    """The contiguous comment block directly above line i (0-based), joined; '' if none."""
    out = []
    j = i - 1
    while j >= 0:
        s = lines[j].strip()
        if s.startswith(("///", "//!", "//", "#")) and not s.startswith(("#[", "#!")):
            out.append(s.lstrip("/#! ").strip())
            j -= 1
        elif s.startswith("#[") and out == []:
            j -= 1
        else:
            break
    return " ".join(reversed(out)).strip()


def config_rows(text):
    """Rows for every pub field of every pub struct in `text` (the config.rs source)."""
    lines = text.split("\n")
    rows = []
    cur = None
    for i, line in enumerate(lines):
        m = re.match(r"^pub struct (\w+)\s*\{", line)
        if m:
            cur = m.group(1)
            continue
        if cur and line.startswith("}"):
            cur = None
            continue
        if cur:
            f = re.match(r"^\s+pub (\w+): ", line)
            if f:
                rows.append((cur, f.group(1), i + 1, doc_before(lines, i)))
    out = []
    for struct, field, ln, doc in rows:
        literal = ('"%s"' % field) in text
        name = "%s.%s" % (struct, field)
        d = re.search(r"impl Default for %s \{.*?\n\}" % struct, text, re.S)
        default = "typed default"
        if d:
            m = re.search(r"\b%s: ([^\n]+?),\s*\n" % field, d.group(0))
            if m:
                default = m.group(1)
        out.append({
            "name": name, "kind": "config", "read at": CONFIG_RS,
            "set by": "owner config" if literal else (
                "daemon flag, test or typed default" if struct == "DaemonConfig" else "unknown (no key literal)"),
            "default": default, "affects": guess_affects(field),
            "stated reason": doc or "none found", "proposal": "keep",
        })
    return out


def guess_affects(field):
    f = field.lower()
    for words, what in (
        (("max", "limit", "budget", "cap", "cost", "tokens", "timeout", "after", "grace"), "budget"),
        (("token", "secret", "key", "trust", "env", "protect"), "trust"),
        (("path", "dir", "file", "root", "home"), "path"),
        (("name", "label", "title", "color", "icon", "display", "notify", "announce"), "display"),
    ):
        if any(w in f for w in words):
            return what
    return "gate" if any(w in f for w in ("enabled", "off", "only", "require", "allow")) else "display"


def site_kind(path, line):
    """'read' or 'set' for one line that names a variable."""
    if path.endswith(".rs"):
        if re.search(r"\.envs?\(|set_var|\.env_set|\benv_pairs?\b|\.insert\(\s*\"" + PREFIX, line):
            return "set"
        if re.search(r"\(\s*\"" + PREFIX + r"[A-Z0-9_]+\"(\.into\(\)|\.to_string\(\)|\.to_owned\(\))?\s*,", line):
            return "set"  # a (name, value) pair for a child's environment
        return "read"
    if path.endswith(".py"):
        if re.search(r"environ\[[^\]]+\]\s*=[^=]|\benv\[[^\]]+\]\s*=[^=]|\.setdefault\(", line):
            return "set"
        return "read"
    if path.endswith(".sh"):
        if re.search(r"(^|\s|;|&&)(export\s+)?" + PREFIX + r"[A-Z0-9_]+=", line):
            return "set"
        return "read"
    return "set"  # yml, toml: an env block or a table key


def set_class(path):
    if path.startswith(".github/"):
        return "CI"
    if path.endswith("build.rs"):
        return "the build"
    if "/tests/" in path or path.endswith("tests.rs") or path.startswith(("scripts/exit/", "scripts/tests/")):
        return "tests only"
    if path.startswith(".mason/"):
        return "owner config"
    if path.startswith("crates/"):
        return "the daemon for a child"
    return "scripts"


def is_test_path(path):
    return set_class(path) == "tests only"


def env_rows(files):
    """files: list of (path, text). One row per distinct variable name."""
    sites = {}
    for path, text in files:
        lines = text.split("\n")
        for i, line in enumerate(lines):
            for m in VAR.finditer(line):
                sites.setdefault(m.group(0), []).append((path, i + 1, site_kind(path, line), doc_before(lines, i)))
    rows = []
    for name in sorted(sites):
        s = sites[name]
        reads = [x for x in s if x[2] == "read"]
        sets = [x for x in s if x[2] == "set"]
        kind = "env-read" if reads else "env-set"
        # Files only, no line numbers: a line number moves whenever anything above it changes, which
        # rewrote dozens of rows and conflicted nearly every pair of branches. Production files first.
        files_at = sorted({x[0] for x in (reads or sets)}, key=lambda f: (is_test_path(f), f))
        by = sorted({set_class(x[0]) for x in sets}) or ["not set in the tree"]
        src_read = any(x[0].startswith("crates/") and not is_test_path(x[0]) for x in reads)
        doc = next((x[3] for x in sorted(s, key=lambda x: (x[0], x[1])) if x[3]), "")
        if name.endswith("_"):
            doc = (doc + " (prefix of a family of names)").strip()
        affects = "test hook" if re.search("TEST|FAKE|STUB|MOCK|_FOR_", name) else "path"
        proposal = "keep"
        if src_read and by == ["tests only"]:
            proposal = "make test-only"
            affects = "test hook"
        rows.append({
            "name": name, "kind": kind, "read at": ", ".join(files_at),
            "set by": " + ".join(by), "default": "unset", "affects": affects,
            "stated reason": doc or "none found", "proposal": proposal,
        })
    for r in rows:
        h = HAND.get(r["name"])
        if h is None:
            for p, v in HAND_PREFIX.items():
                if r["name"].startswith(p):
                    h = v
        if h:
            r["affects"], r["stated reason"], r["proposal"] = h
    return rows


def apply_hand_config(rows):
    for r in rows:
        h = HAND_CONFIG.get(r["name"])
        if h:
            r["affects"], r["stated reason"], r["proposal"] = h
        if r["name"].startswith("DaemonConfig.") and r["set by"].startswith("daemon flag"):
            # DaemonConfig is built by main.rs from flags and by tests; it is not a TOML table
            r["stated reason"] = r["stated reason"] + "; checked by hand (no TOML key)"
    return rows


def list_files(root):
    names = []
    try:
        out = subprocess.run(["git", "ls-files", "--cached", "--others", "--exclude-standard"],
                             cwd=root, capture_output=True, text=True, check=True).stdout
        names = [n for n in out.split("\n") if n]
    except (OSError, subprocess.CalledProcessError):
        for d, dirs, fs in os.walk(root):
            dirs[:] = [x for x in dirs if x not in SKIP_DIRS]
            names += [os.path.relpath(os.path.join(d, f), root) for f in fs]
    return sorted(n for n in names if n.endswith(EXTS) and not n.startswith(SKIP_PREFIX)
                  and os.path.isfile(os.path.join(root, n)))


def read_all(root):
    files = []
    for n in list_files(root):
        try:
            with open(os.path.join(root, n), encoding="utf-8") as f:
                files.append((n, f.read()))
        except (OSError, UnicodeDecodeError):
            pass
    return files


def build(root):
    files = read_all(root)
    cfg = next((t for p, t in files if p == CONFIG_RS), "")
    rows = apply_hand_config(config_rows(cfg)) + env_rows(files)
    return rows


def clean(s):
    return s.replace("\t", " ").replace("\n", " ")


def render(rows):
    out = ["\t".join(COLS)]
    for r in rows:
        out.append("\t".join(clean(r[c]) for c in COLS))
    return "\n".join(out) + "\n"


def read_census(path):
    with open(path, encoding="utf-8") as f:
        lines = f.read().split("\n")
    return [l.split("\t") for l in lines[1:] if l]


def reasonless(rows, baseline):
    """Names outside `baseline` whose freshly built reason is empty or `none found` (#4421)."""
    out = []
    for r in rows:
        why = r["stated reason"].strip().lower()
        if r["name"] not in baseline and (not why or why.startswith("none found")):
            out.append(r["name"])
    return out


def read_baseline(root):
    try:
        with open(os.path.join(root, "docs/config/census-baseline.txt"), encoding="utf-8") as f:
            return {l.strip() for l in f if l.strip() and not l.strip().startswith("#")}
    except FileNotFoundError:
        return set()


def check(root):
    """Names the tree has and the census file lacks, rows it has twice, and names that the
    generator can find no reason for, whatever the committed row still says."""
    have = {}
    for r in read_census(os.path.join(root, "docs/config/census.tsv")):
        have[r[0]] = have.get(r[0], 0) + 1
    rows = build(root)
    want = [r["name"] for r in rows]
    problems = ["missing: " + n for n in want if n not in have]
    problems += ["duplicate: " + n for n, c in have.items() if c > 1]
    problems += ["stale: " + n for n in have if n not in set(want)]
    problems += ["reasonless: " + n for n in reasonless(rows, read_baseline(root))]
    return problems


FIXTURE_CONFIG = """\
/// First.
pub struct AaaCfg {
    /// How many.
    pub count: u64,
    pub label: String,
}

impl Default for AaaCfg {
    fn default() -> Self {
        Self { count: 3, label: String::new() }
    }
}

pub struct BbbCfg {
    pub enabled: bool,
}
fn parse(t: &str) { t.get("count"); t.get("enabled"); }
"""
FIXTURE_SRC = 'fn f() { let _ = std::env::var("' + PREFIX + 'X"); }\n'


def self_test():
    rows = config_rows(FIXTURE_CONFIG)
    assert [r["name"] for r in rows] == ["AaaCfg.count", "AaaCfg.label", "BbbCfg.enabled"], rows
    assert rows[0]["stated reason"] == "How many." and rows[1]["stated reason"] == "none found"
    assert rows[0]["set by"] == "owner config" and rows[1]["set by"].startswith("unknown"), rows
    assert rows[2]["read at"] == CONFIG_RS
    er = env_rows([("crates/x/src/lib.rs", FIXTURE_SRC),
                   ("scripts/a.sh", "export " + PREFIX + "Y=1\n"),
                   ("crates/x/tests/t.rs", 'cmd.env("' + PREFIX + 'Z", "1");\n' + 'std::env::var("' + PREFIX + 'Z")\n')])
    by = {r["name"]: r for r in er}
    x = by[PREFIX + "X"]
    assert x["kind"] == "env-read" and x["read at"] == "crates/x/src/lib.rs" and x["set by"] == "not set in the tree"
    y = by[PREFIX + "Y"]
    assert y["kind"] == "env-set" and y["set by"] == "scripts"
    z = by[PREFIX + "Z"]
    assert z["read at"] == "crates/x/tests/t.rs", z
    two = env_rows([("crates/x/src/a.rs", FIXTURE_SRC + FIXTURE_SRC), ("crates/x/src/b.rs", FIXTURE_SRC)])[0]
    assert two["read at"] == "crates/x/src/a.rs, crates/x/src/b.rs", two  # each file once, no lines
    assert z["set by"] == "tests only" and z["proposal"] == "keep"  # read only by a test: not a production hook
    z2 = env_rows([("crates/x/src/lib.rs", FIXTURE_SRC), ("crates/x/tests/t.rs", 'c.env("' + PREFIX + 'X", "1");\n')])[0]
    assert z2["proposal"] == "make test-only" and z2["affects"] == "test hook", z2
    above = "// Why.\n" + FIXTURE_SRC
    apart = "// Why.\nfn g() {}\n" + FIXTURE_SRC
    assert reasonless(env_rows([("crates/x/src/lib.rs", above)]), set()) == []
    lost = env_rows([("crates/x/src/lib.rs", apart)])
    assert reasonless(lost, set()) == [PREFIX + "X"], lost  # one line too far away
    assert reasonless(lost, {PREFIX + "X"}) == []
    assert reasonless(rows, set()) == ["AaaCfg.label", "BbbCfg.enabled"]
    text = render(rows + er)
    assert text.split("\n")[0].split("\t") == COLS
    assert all(len(l.split("\t")) == 8 for l in text.strip().split("\n"))
    print("OK self-test")


def main(argv):
    root = "."
    if "--root" in argv:
        root = argv[argv.index("--root") + 1]
    if "--self-test" in argv:
        self_test()
        return 0
    if "--check" in argv:
        problems = check(root)
        for p in problems:
            print(p)
        print("config census: %d problem(s)" % len(problems))
        if any(not p.startswith("reasonless: ") for p in problems):
            print("rebuild it with: python3 -I docs/config/config-census.py")
        if any(p.startswith("reasonless: ") for p in problems):
            print("state the reason in a comment directly above a line that names it")
        return 1 if problems else 0
    out = os.path.join(root, "docs/config/census.tsv")
    if "--out" in argv:
        out = argv[argv.index("--out") + 1]
    rows = build(root)
    with open(out, "w", encoding="utf-8") as f:
        f.write(render(rows))
    print("wrote %d rows to %s" % (len(rows), out))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
