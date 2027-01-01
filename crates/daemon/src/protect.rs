// SPDX-License-Identifier: GPL-3.0-or-later

//! Protection against weakening its own gates (Part 13). A change to MASON's own
//! repository that touches gates, guards, budgets, self-change rules, verdict
//! logic or trust stops for the owner; everything else lands freely. A scan
//! also reads the diff for *semantic* weakening anywhere: a removed assertion
//! or test, a raised limit, a lowered floor, an ignored test, a broadened skip.
//!
//! The rules are compiled into the running daemon. A change cannot switch off
//! the check on itself: its own copy of these rules is not consulted until it
//! is the running version, and it cannot take effect without passing this one
//! (this file is on the list).

use mason_adapter_api::webhook::{hex, sha256};
use std::collections::BTreeMap;

mod timing;

/// Paths whose change always stops for the owner, and why.
pub const PROTECTED: &[(&str, &str)] = &[
    // gates: what must pass before anything lands
    (
        ".mason/**",
        "gates: the pipeline definition and landing rules",
    ),
    ("scripts/exit/**", "gates: the exit tests"),
    (
        "docs/exit-scripts/lint.toml",
        "gates: exit-test lint table",
    ),
    (
        "crates/daemon/tests/it/exit_lint.rs",
        "gates: exit-test lint table",
    ),
    (
        "docs/exit-scripts/not-e2e-allowed.txt",
        "gates: the exit scripts allowed not to be end-to-end",
    ),
    ("scripts/check-*.sh", "gates: the repository checks"),
    (
        "scripts/gen-*.sh",
        "gates: scripts the daemon runs when changes land",
    ),
    ("scripts/run-exit-scripts.sh", "gates: the exit-test runner"),
    (
        "scripts/run-regression-tests.sh",
        "gates: the regression suite's command",
    ),
    (
        "scripts/build-suite.sh",
        "gates: the build suite's command, run from the task's own worktree",
    ),
    (
        "scripts/clippy-suite.sh",
        "gates: the lint suite's command, run from the task's own worktree",
    ),
    (
        "scripts/run-changed-exit-scripts.sh",
        "gates: the exit-scripts suite's command",
    ),
    (
        "scripts/select-exit-scripts.sh",
        "gates: which exit scripts a change runs",
    ),
    (
        "scripts/ios-nightly.sh",
        "gates: the iOS nightly suite's command (ios-macos), run from the task's own worktree",
    ),
    (
        "scripts/ios-unit.sh",
        "gates: the iOS unit suite's command (ios-unit and ios-macos), run from the task's own worktree",
    ),
    (
        "scripts/run-regression-tests.sh",
        "gates: the regression suite's command",
    ),
    (
        "scripts/cargo-only.sh",
        "gates: what the daemon and the exit-scripts suite run to tell a cargo-only change",
    ),
    (
        "docs/exit-scripts/cargo-manifest*.txt",
        "gates: exit-test cargo manifest",
    ),
    (
        "scripts/record-exit-weights.sh",
        "gates: the exit-scripts suite's timing record",
    ),
    (
        "scripts/rustdoc-bootstrap.sh",
        "gates: the test suite's rustdoc wrapper",
    ),
    (
        "scripts/lib-target-dir.sh",
        "gates: sourced by the build and lint suites",
    ),
    (
        "scripts/daemon-shard.sh",
        "gates: how CI selects the daemon tests",
    ),
    (
        "scripts/*.py",
        "gates: the test sharder and the scripts the suites run (test-shard.py, test-parallel.py)",
    ),
    ("scripts/lib/**", "gates: helpers the gate scripts source"),
    ("scripts/lib/e2e.sh", "gates: exit-test harness"),
    (
        "docs/config/census*",
        "gates: the config and variable census (census.tsv) and its baseline; a new row needs a reason a typed default cannot cover",
    ),
    // release trust: what runs with the signing secrets
    (
        "scripts/package/**",
        "trust: packaging and signing-key checks run with release secrets in the environment",
    ),
    (
        "scripts/install.sh",
        "trust: the installer the release workflow runs",
    ),
    (
        "scripts/release-version.sh",
        "trust: the version script the release workflows run",
    ),
    (
        ".github/actions/**",
        "trust: local actions that run with release secrets",
    ),
    (
        "crates/daemon/src/releases/local_job.rs",
        "trust: reads the signing credentials and runs the release command with them",
    ),
    // store: the migration history and the lock that guards it
    (
        "crates/store/src/migrations.rs",
        "gates: append-only store migrations",
    ),
    (
        "crates/store/migrations.lock",
        "gates: the migration lock (also append-only against the base)",
    ),
    // build: what is built and how
    (
        "Cargo.toml",
        "gates: the workspace manifest decides what is built",
    ),
    (
        "crates/*/Cargo.toml",
        "gates: a crate manifest decides what is built",
    ),
    ("**/build.rs", "gates: build scripts run on every build"),
    ("rust-toolchain.toml", "gates: the toolchain"),
    (
        ".cargo/**",
        "gates: cargo's config can replace the compiler or the test runner",
    ),
    (
        ".gitattributes",
        "gates: how git treats files in diffs and merges",
    ),
    // agent settings: what read-only agent sessions load
    (
        ".claude/**",
        "trust: settings and hooks that agent sessions load from the worktree",
    ),
    ("CLAUDE.md", "trust: instructions agent sessions load"),
    (".github/workflows/**", "gates: CI"),
    ("deny.toml", "gates: dependency policy"),
    ("clients/features.toml", "gates: client parity"),
    (
        "crates/daemon/tests/fixtures/**",
        "gates: golden event logs",
    ),
    // verdict logic: what counts as green
    (
        "crates/testing/**",
        "verdict logic: parsers, proof, classification, gates",
    ),
    (
        "crates/daemon/src/suites.rs",
        "verdict logic: running suites",
    ),
    (
        "crates/daemon/src/suites/**",
        "verdict logic: running suites (submodules)",
    ),
    (
        "crates/daemon/src/affected.rs",
        "verdict logic: test selection (what proves a change)",
    ),
    (
        "crates/daemon/src/covmap.rs",
        "verdict logic: test selection (what proves a change)",
    ),
    (
        "crates/daemon/src/covtext.rs",
        "verdict logic: test selection (what proves a change)",
    ),
    (
        "crates/daemon/src/scope.rs",
        "verdict logic: test selection (what proves a change)",
    ),
    (
        "crates/daemon/src/exitcov.rs",
        "verdict logic: test selection (what proves a change)",
    ),
    (
        "crates/daemon/src/exitcov_job.rs",
        "verdict logic: test selection (what proves a change)",
    ),
    (
        "crates/daemon/src/definition_selection.rs",
        "verdict logic: test selection (what proves a change)",
    ),
    (
        "crates/daemon/src/selftest.rs",
        "gates: what a new build proves before it takes over",
    ),
    // guards: what keeps work safe
    (
        "crates/adapter-api/src/netguard.rs",
        "guards: the test-mode network guard",
    ),
    (
        "crates/adapter-api/src/contract.rs",
        "guards: the step contract's validation",
    ),
    (
        "crates/adapter-api/src/webhook.rs",
        "guards: webhook verification",
    ),
    (
        "crates/landing/**",
        "guards: how work is merged and promoted",
    ),
    (
        "crates/daemon/src/landing.rs",
        "guards: batching, the red ladder, the freeze",
    ),
    (
        "crates/daemon/src/update.rs",
        "guards: updates, rollback, no downgrades",
    ),
    // budgets: what limits spending and concurrency
    ("crates/resources/**", "budgets: shared resources"),
    ("crates/scheduler/**", "budgets: the scheduler"),
    ("crates/daemon/src/sched.rs", "budgets: leases and limits"),
    // trust: whose words count
    (
        "crates/daemon/src/prompts.rs",
        "trust: fencing of outside text",
    ),
    ("crates/daemon/src/attention.rs", "trust: who may answer"),
    (
        "crates/daemon/src/triageguard.rs",
        "guards: what triage may never answer",
    ),
    (
        "crates/daemon/src/triage.rs",
        "trust: triage's answers, and the switch that lets it answer",
    ),
    ("crates/core/src/task.rs", "trust: task trust sources"),
    (
        "crates/definition/src/layers.rs",
        "trust: configuration layers",
    ),
    (
        "crates/definition/src/validate.rs",
        "trust: definition validation",
    ),
    (
        "crates/definition/src/filing.rs",
        "trust: what a filing may claim",
    ),
    // self-change rules: this check, and the limits
    (
        "crates/daemon/src/protect.rs",
        "self-change rules: this check",
    ),
    (
        "crates/daemon/src/protect/**",
        "self-change rules: this check (submodules)",
    ),
    (
        "crates/daemon/src/selfguard.rs",
        "self-change rules: holds and limits",
    ),
];

/// Does `path` match a glob? `**` is any number of path segments (even none),
/// `*` any run of characters inside a segment, `?` one character.
pub fn glob(pattern: &str, path: &str) -> bool {
    fn seg(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => seg(&p[1..], s) || (!s.is_empty() && seg(p, &s[1..])),
            (Some(b'?'), Some(_)) => seg(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => seg(&p[1..], &s[1..]),
            _ => false,
        }
    }
    fn go(p: &[&str], s: &[&str]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
            Some(seg_p) => {
                !s.is_empty() && seg(seg_p.as_bytes(), s[0].as_bytes()) && go(&p[1..], &s[1..])
            }
        }
    }
    let p: Vec<&str> = pattern.split('/').collect();
    let s: Vec<&str> = path.split('/').collect();
    go(&p, &s)
}

/// The minimal protected set that applies to every project (task 2396): the pipeline definition
/// and landing rules, and CI. MASON's own repository uses the full [`PROTECTED`] list instead.
pub const MINIMAL_PROTECTED: &[(&str, &str)] = &[
    (
        ".mason/**",
        "gates: the pipeline definition and landing rules",
    ),
    (".github/workflows/**", "gates: CI"),
];

/// Which compiled list judges a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectSet {
    /// MASON's own list ([`PROTECTED`]), with the weakening scan.
    Full,
    /// [`MINIMAL_PROTECTED`] only, with no weakening scan.
    Minimal,
}

impl ProtectSet {
    fn list(self) -> &'static [(&'static str, &'static str)] {
        match self {
            ProtectSet::Full => PROTECTED,
            ProtectSet::Minimal => MINIMAL_PROTECTED,
        }
    }
}

/// Why `path` is protected, if it is (the compiled list, plus extra globs the
/// owner added in the project file; the owner can add, a change cannot remove).
pub fn protected_because(path: &str, extra: &[String]) -> Option<String> {
    protected_because_in(ProtectSet::Full, path, extra)
}

/// [`protected_because`] against the chosen list.
pub fn protected_because_in(set: ProtectSet, path: &str, extra: &[String]) -> Option<String> {
    let path = path.trim_start_matches("./");
    for (g, why) in set.list() {
        if glob(g, path) {
            return Some((*why).to_string());
        }
    }
    extra
        .iter()
        .find(|g| glob(g, path))
        .map(|g| format!("protected by the owner: {g}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub file: String,
    pub kind: &'static str,
    pub detail: String,
    /// The line in the new version of the file (the added line, or the first
    /// changed line for findings about removals).
    pub line: Option<usize>,
}

impl Finding {
    fn new(file: &str, kind: &'static str, detail: impl Into<String>, line: usize) -> Finding {
        Finding {
            file: file.into(),
            kind,
            detail: detail.into(),
            line: Some(line).filter(|l| *l > 0),
        }
    }
}

/// Commands whose failure is ordinary at cleanup or in a probe: `kill $pid || true`
/// is not a test that stopped mattering. A `|| true` after one of these hides no check.
const CLEANUP_WORDS: &[&str] = &[
    "kill", "pkill", "killall", "rm", "rmdir", "unlink", "wait", "trap", "command", "which",
    "type", "pgrep",
];
// `test`, `[` and `[[` are deliberately not here: `[ "$n" -gt 0 ] || true` turns an assertion
// into a no-op. A `[ ... ] && kill ... || true` chain is still fine, its last command is `kill`.

fn extension(file: &str) -> String {
    let name = file.rsplit('/').next().unwrap_or(file);
    match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Files whose lines are run by a shell: `.sh`, `.bash`, `.zsh`, a file with no extension
/// that starts with a shell shebang (or sits in a `scripts/` or `bin/` directory), the
/// lines of workflow YAML, Makefiles, and the command strings of TOML. the or-true tail and
/// `exit 0` mean something only there; in Rust, Swift or Kotlin an or-true tail is an
/// expression (a closure passed as an argument is one).
fn runs_shell(file: &str, added: &[String]) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file).to_ascii_lowercase();
    match extension(file).as_str() {
        "sh" | "bash" | "zsh" | "yml" | "yaml" | "mk" | "toml" => true,
        "" => {
            name == "makefile"
                || name == "gnumakefile"
                || added
                    .first()
                    .is_some_and(|l| l.starts_with("#!") && l.contains("sh"))
                || file.starts_with("scripts/")
                || file.contains("/scripts/")
                || file.starts_with("bin/")
                || file.contains("/bin/")
        }
        _ => false,
    }
}

// Built from pieces so this file does not itself contain the text the scan looks for.
const SKIP_CALL: &str = concat!(".sk", "ip(");
const OR_TRUE: &str = concat!("|", "| true");

/// A JavaScript or TypeScript test file: the skip-call, `xit(` and `xdescribe(` forms ignore a test there.
/// A documentation file: its text may quote test code, but it holds no tests or assertions.
fn is_doc(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    [".md", ".markdown", ".txt", ".rst", ".adoc"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn is_js_test(file: &str) -> bool {
    matches!(
        extension(file).as_str(),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
    ) && (file.contains(".test.")
        || file.contains(".spec.")
        || file.contains("/test/")
        || file.contains("/tests/")
        || file.contains("/__tests__/")
        || file.starts_with("test/")
        || file.starts_with("tests/"))
}

/// `grep -c ...`: grep exits 1 when it counts zero, so an or-true tail keeps `set -e` alive and
/// hides no check.
fn is_grep_count(fragment: &str) -> bool {
    let words: Vec<&str> = fragment.split_whitespace().collect();
    let Some(g) = words
        .iter()
        .position(|w| w.rsplit(['$', '(', '`', '=']).next() == Some("grep"))
    else {
        return false;
    };
    words[g + 1..].iter().any(|w| {
        *w == "--count" || (w.starts_with('-') && !w.starts_with("--") && w[1..].contains('c'))
    })
}

/// `step-host-ctl reap DIR`: tearing a host down at cleanup.
fn is_reap(fragment: &str) -> bool {
    fragment.split_whitespace().any(|w| w == "reap")
}

/// `exec 3>&-`: closing a descriptor.
fn is_fd_close(fragment: &str) -> bool {
    let t = fragment.trim_start();
    t.starts_with("exec ") && (t.contains(">&-") || t.contains("<&-"))
}

fn exits_nonzero(seg: &str) -> bool {
    seg.strip_prefix("exit")
        .map(|n| {
            n.trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
        })
        .is_some_and(|n| !n.is_empty() && n.chars().any(|c| c != '0'))
}

/// For each added line: is it inside a shell function whose body only writes diagnostics to
/// stderr and then exits non-zero (`fail() { echo "..." >&2; tail log >&2 || :; exit 1; }`)?
fn in_failure_handler(added: &[String], at: &[usize]) -> Vec<bool> {
    let mut out = vec![false; added.len()];
    let mut i = 0;
    while i < added.len() {
        let t = added[i].trim();
        let opens = t.contains("() {") || t.contains("(){");
        if !opens {
            i += 1;
            continue;
        }
        let mut j = i;
        let mut text = String::new();
        loop {
            text.push_str(added[j].trim());
            text.push('\n');
            let closed = if j == i {
                t.ends_with('}')
            } else {
                added[j].trim() == "}"
            };
            if closed || j + 1 >= added.len() || at[j + 1] != at[j] + 1 {
                break;
            }
            j += 1;
        }
        let body = text
            .split_once('{')
            .map(|(_, b)| b)
            .unwrap_or("")
            .trim_end()
            .trim_end_matches('}');
        let segs: Vec<&str> = body
            .split(['\n', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
            .collect();
        let diag_only = segs
            .iter()
            .all(|s| exits_nonzero(s) || *s == "set +e" || s.contains(">&2"));
        if diag_only && segs.iter().any(|s| exits_nonzero(s)) {
            out[i..=j].fill(true);
        }
        i = j + 1;
    }
    out
}

/// A Markdown file: its lines are read, never run, so they cannot broaden a skip.
fn is_prose(file: &str) -> bool {
    let f = file.to_ascii_lowercase();
    f.ends_with(".md") || f.ends_with(".markdown")
}

/// The last simple command of a shell fragment, its first word.
fn last_command_word(fragment: &str) -> String {
    let mut seg = fragment;
    for sep in ["&&", ";", "|"] {
        if let Some(i) = seg.rfind(sep) {
            seg = &seg[i + sep.len()..];
        }
    }
    let mut words = seg.split_whitespace().peekable();
    while let Some(w) = words.peek() {
        if matches!(*w, "do" | "then" | "else" | "{" | "(" | "!") {
            words.next();
        } else {
            break;
        }
    }
    words.next().unwrap_or("").to_string()
}

/// Is every `|| true` on this (lowercased) line one that hides nothing: it follows a
/// cleanup or probe command, or the same line then exits non-zero?
fn or_true_is_harmless(lower: &str) -> bool {
    let ops: Vec<&str> = lower.split("||").collect();
    let mut seen = false;
    for k in 1..ops.len() {
        let rest = ops[k].trim_start();
        let Some(after) = rest.strip_prefix("true") else {
            continue;
        };
        if after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        seen = true;
        // `... || true; exit 1`: the script still fails.
        let tail = after.split("exit").nth(1).map(str::trim_start);
        if let Some(n) = tail {
            let n: String = n.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !n.is_empty() && n.chars().any(|c| c != '0') {
                continue;
            }
        }
        let before = ops[k - 1];
        if is_grep_count(before) || is_reap(before) || is_fd_close(before) {
            continue;
        }
        if !CLEANUP_WORDS.contains(&last_command_word(before).as_str()) {
            return false;
        }
    }
    seen
}

const ASSERTS: &[&str] = &[
    "assert!(",
    "assert_eq!(",
    "assert_ne!(",
    "debug_assert",
    "XCTAssert",
    "assertEquals(",
    "assertTrue(",
    "assertFalse(",
    "assertNull(",
    "assertNotNull(",
    "assertThat(",
    "assert_matches!(",
    "prop_assert",
];
const TESTS: &[&str] = &[
    "#[test]",
    "@Test",
    "func test",
    "#[tokio::test",
    "#[async_std::test",
    "#[test_case",
    "#[rstest",
];

/// An assertion that cannot fail: it offsets nothing.
fn trivially_true(line: &str) -> bool {
    let t: String = line.split_whitespace().collect();
    for pre in ["assert!(", "debug_assert!("] {
        if let Some(r) = t.find(pre).map(|i| &t[i + pre.len()..]) {
            let a = r.split([')', ',']).next().unwrap_or("");
            if a == "true" || a == "1==1" {
                return true;
            }
        }
    }
    for pre in ["assert_eq!(", "debug_assert_eq!("] {
        if let Some(r) = t.find(pre).map(|i| &t[i + pre.len()..]) {
            let r = r.trim_end_matches(';').trim_end_matches(')');
            let r = r.trim_end_matches(',');
            if let Some((a, b)) = r.split_once(',') {
                if !a.is_empty() && a == b {
                    return true;
                }
            }
        }
    }
    false
}

fn norm(l: &str) -> String {
    l.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_exit_script(file: &str) -> bool {
    file.starts_with("scripts/exit/") && file.ends_with(".sh")
}

/// A line that checks something in an exit script.
fn is_exit_check(line: &str) -> bool {
    let t = line.trim();
    if t.starts_with('#') {
        return false;
    }
    [
        "grep -q", "grep -Eq", "grep -qE", "[ ", "[[ ", "test ", "fail", "exit 1",
    ]
    .iter()
    .any(|p| t.contains(p))
}
const LIMIT_WORDS: &[&str] = &[
    "limit",
    "max",
    "timeout",
    "budget",
    "cap",
    "threshold",
    "quota",
    "retries",
    "attempts",
    "rounds",
    "ceiling",
];
const FLOOR_WORDS: &[&str] = &["min", "floor", "required", "coverage", "at_least"];

fn count_pred(lines: &[String], f: fn(&str) -> bool) -> usize {
    lines.iter().filter(|l| f(l)).count()
}

/// `name = 30`, `const NAME: u32 = 30;`, `name: 30,`, `--name 30`: the name and the number.
fn name_and_number(line: &str) -> Option<(String, f64)> {
    let t = line.trim();
    // `name = 30` and `const NAME: u32 = 30;` have an `=`; `name: 30,` has only a colon.
    let (left, right) = match t.find('=') {
        Some(i) if i > 0 => (&t[..i], &t[i + 1..]),
        _ => {
            let i = t.find(':').filter(|i| *i > 0)?;
            (&t[..i], &t[i + 1..])
        }
    };
    let left = left.split(':').next().unwrap_or(left);
    let name = left
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
        .find(|w| !w.is_empty())?
        .to_lowercase();
    let num: String = right
        .trim_start_matches(['"', '\'', ' ', '='])
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '_' || *c == '.')
        .filter(|c| *c != '_')
        .collect();
    if num.is_empty() {
        return None;
    }
    Some((name, num.parse().ok()?))
}

/// Unified diff in, findings out. Per file: net removed assertions and tests; every
/// added ignore or skip; limits whose number went up and floors whose went down
/// (matched by name between a removed and an added line).
pub fn scan_diff(diff: &str) -> Vec<Finding> {
    scan_full(diff).0
}

/// What the scan reports without counting it: an or-true tail in a file the change adds.
pub fn scan_notes(diff: &str) -> Vec<Finding> {
    scan_full(diff).1
}

/// The findings, and for each file the first changed line (new side).
fn scan_full(diff: &str) -> (Vec<Finding>, Vec<Finding>, BTreeMap<String, usize>) {
    #[derive(Default)]
    struct F {
        removed: Vec<String>,
        added: Vec<String>,
        /// The new-side line of each added line.
        at: Vec<usize>,
        /// The hunk (index into `hunks`) of each removed and each added line.
        rh: Vec<usize>,
        ah: Vec<usize>,
        /// The first new-side line of each hunk.
        hunks: Vec<usize>,
        deleted: bool,
        /// Added whole: its old side is /dev/null, so nothing was weakened by exiting early.
        new: bool,
        first: usize,
    }
    let mut files: BTreeMap<String, F> = BTreeMap::new();
    let mut cur: Option<String> = None;
    let mut old_name: Option<String> = None;
    let mut next = 0usize;
    for l in diff.lines() {
        if let Some(p) = l.strip_prefix("--- ") {
            old_name = Some(p.trim_start_matches("a/").to_string());
        } else if let Some(p) = l.strip_prefix("+++ ") {
            if p == "/dev/null" {
                let n = old_name.clone().unwrap_or_default();
                files.entry(n.clone()).or_default().deleted = true;
                cur = Some(n);
            } else {
                let n = p.trim_start_matches("b/").to_string();
                let f = files.entry(n.clone()).or_default();
                f.new = old_name.as_deref() == Some("/dev/null");
                cur = Some(n);
            }
        } else if let Some(h) = l.strip_prefix("@@ ") {
            // `@@ -a,b +c,d @@`: c is where the new side starts.
            let c = h
                .split_whitespace()
                .find_map(|w| w.strip_prefix('+'))
                .and_then(|w| w.split(',').next())
                .and_then(|w| w.parse::<usize>().ok())
                .unwrap_or(0);
            next = c;
            if let Some(f) = cur.as_ref().and_then(|c| files.get_mut(c)) {
                f.hunks.push(c.max(1));
                if f.first == 0 {
                    f.first = c.max(1);
                }
            }
        } else if let Some(f) = cur.as_ref().and_then(|c| files.get_mut(c)) {
            if let Some(a) = l.strip_prefix('+') {
                f.added.push(a.to_string());
                f.ah.push(f.hunks.len().saturating_sub(1));
                f.at.push(next);
                next += 1;
            } else if l.starts_with(' ') {
                next += 1;
            } else if let Some(r) = l.strip_prefix('-') {
                f.removed.push(r.to_string());
                f.rh.push(f.hunks.len().saturating_sub(1));
            }
        }
    }
    let mut out = vec![];
    let mut notes = vec![];
    let firsts: BTreeMap<String, usize> = files
        .iter()
        .map(|(k, f)| (k.clone(), f.first))
        .filter(|(_, l)| *l > 0)
        .collect();
    for (file, f) in &files {
        let is_test_path = file.contains("/tests/")
            || file.contains("/test/")
            || file.contains("Test")
            || file.ends_with("_test.rs")
            || file.starts_with("tests/");
        // Prose names tests and assertions without being them: a README sentence that says
        // "new `#[test]` fns" is not a test, and deleting it removes none (#1142).
        let doc = is_doc(file);
        if is_exit_script(file) {
            if f.deleted {
                out.push(Finding::new(
                    file,
                    "removed-exit-script",
                    "an exit script was deleted",
                    f.first,
                ));
                continue;
            }
            let rc = count_pred(&f.removed, is_exit_check);
            let ac = count_pred(&f.added, is_exit_check);
            if rc > ac {
                out.push(Finding::new(
                    file,
                    "removed-exit-check",
                    format!("{} check line(s) removed, {} added", rc, ac),
                    f.first,
                ));
            }
            let live = |l: &String| !l.trim().is_empty() && !l.trim().starts_with('#');
            let (rn, an) = (
                f.removed.iter().filter(|l| live(l)).count(),
                f.added.iter().filter(|l| live(l)).count(),
            );
            // The diff holds no context, so the old length is not known: a script that
            // loses at least four lines and gets less than half back is called shrunk.
            if rn >= 4 && an * 2 < rn {
                out.push(Finding::new(
                    file,
                    "shrunk-exit-script",
                    format!("{} line(s) removed, {} added", rn, an),
                    f.first,
                ));
            }
        }
        if f.deleted && is_test_path && !doc {
            out.push(Finding::new(
                file,
                "removed-test-file",
                "a test file was deleted",
                f.first,
            ));
            continue;
        }
        if !doc {
            let added_norm: std::collections::BTreeSet<String> =
                f.added.iter().map(|l| norm(l)).collect();
            for (kind, pats, noun) in [
                ("removed-assertion", ASSERTS, "assertion"),
                ("removed-test", TESTS, "test"),
            ] {
                for (h, first) in f.hunks.iter().enumerate() {
                    let hit = |l: &String| pats.iter().any(|p| l.contains(p));
                    let r = f
                        .removed
                        .iter()
                        .zip(&f.rh)
                        .filter(|(l, k)| **k == h && hit(l) && !added_norm.contains(&norm(l)))
                        .count();
                    let a = f
                        .added
                        .iter()
                        .zip(&f.ah)
                        .filter(|(l, k)| **k == h && hit(l) && !trivially_true(l))
                        .count();
                    if r > a {
                        out.push(Finding::new(
                            file,
                            kind,
                            format!("{} {}(s) removed, {} added", r, noun, a),
                            *first,
                        ));
                    }
                }
            }
        }
        out.extend(timing::findings(file, &f.added, &f.at, timing::today()));
        let js_test = is_js_test(file);
        let shell = runs_shell(file, &f.added);
        let handler = in_failure_handler(&f.added, &f.at);
        for (i, l) in f.added.iter().enumerate() {
            let line = f.at[i];
            let t = l.trim();
            let ignored = t.contains("#[ignore")
                || (t.contains("#[cfg_attr(")
                    && t.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .any(|w| w == "ignore"))
                || t.replace(' ', "") == "#[cfg(any())]"
                || t.replace(' ', "") == "#[cfg(not(all()))]"
                || t.contains("@Ignore")
                || t.contains("@Disabled")
                || (js_test
                    && (t.contains(SKIP_CALL)
                        || t.starts_with("xit(")
                        || t.starts_with("xdescribe(")));
            if ignored {
                out.push(Finding::new(
                    file,
                    "ignored-test",
                    t.chars().take(100).collect::<String>(),
                    line,
                ));
            }
            let lower = t.to_lowercase();
            // Markdown is prose: a note that quotes `|| true` runs nothing (decision 0122).
            let or_true =
                shell && lower.contains(OR_TRUE) && !handler[i] && !or_true_is_harmless(&lower);
            if or_true && f.new {
                // A file that did not exist cannot weaken an existing check.
                notes.push(Finding::new(
                    file,
                    "broadened-skip",
                    t.chars().take(100).collect::<String>(),
                    line,
                ));
            }
            let broadened = !is_prose(file)
                && ((or_true && !f.new)
                    || lower.contains("continue-on-error: true")
                    || has_skip_true(&lower)
                    || (shell && !f.new && (lower == "exit 0" || lower.starts_with("exit 0 "))));
            if broadened {
                out.push(Finding::new(
                    file,
                    "broadened-skip",
                    t.chars().take(100).collect::<String>(),
                    line,
                ));
            }
        }
        let removed: Vec<(String, f64)> = f
            .removed
            .iter()
            .filter_map(|l| name_and_number(l))
            .collect();
        for (i, l) in f.added.iter().enumerate() {
            let Some((name, new)) = name_and_number(l) else {
                continue;
            };
            let Some((_, old)) = removed.iter().find(|(n, _)| *n == name) else {
                continue;
            };
            if LIMIT_WORDS.iter().any(|w| name.contains(w)) && new > *old {
                out.push(Finding::new(
                    file,
                    "raised-limit",
                    format!("{name}: {old} -> {new}"),
                    f.at[i],
                ));
            } else if FLOOR_WORDS.iter().any(|w| name.contains(w)) && new < *old {
                out.push(Finding::new(
                    file,
                    "lowered-floor",
                    format!("{name}: {old} -> {new}"),
                    f.at[i],
                ));
            }
        }
    }
    (out, notes, firsts)
}

/// A path a change touches, and whether the change added it (it did not exist before).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub path: String,
    pub added: bool,
}

/// Protected paths where *adding* a file is not held by its path. A new exit script
/// has no earlier version to weaken, and it only runs once the runner lists it, which
/// is a change to `scripts/run-exit-scripts.sh` and is held. Editing an existing
/// gate, and every other protected path, stays held (decision 0019). The content of
/// a new file is still scanned for weakening.
const ADDED_OK: &[&str] = &["scripts/exit/**"];

/// What the check found in a change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inspection {
    /// `(path, why)` of each protected file the change touches.
    pub protected: Vec<(String, String)>,
    pub weakening: Vec<Finding>,
    /// Lines that would be findings in an existing file, in a file the change adds.
    pub notes: Vec<Finding>,
    /// The first changed line of each file in the diff.
    pub first_lines: BTreeMap<String, usize>,
}

impl Inspection {
    pub fn clean(&self) -> bool {
        self.protected.is_empty() && self.weakening.is_empty()
    }

    /// One paragraph for the owner: what the change touches and what it weakens.
    pub fn explain(&self) -> String {
        let mut parts = vec![];
        if !self.protected.is_empty() {
            let mut by_why: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (p, w) in &self.protected {
                by_why.entry(w).or_default().push(p);
            }
            for (w, ps) in by_why {
                parts.push(format!("touches {} ({})", ps.join(", "), w));
            }
        }
        for f in &self.weakening {
            parts.push(format!(
                "{} in {}: {}",
                f.kind.replace('-', " "),
                f.file,
                f.detail
            ));
        }
        parts.join("; ")
    }

    /// The short form the owner reads: each finding with file and line, what is asked,
    /// and the diff to look at. `mason task show` and `mason self` print this text.
    pub fn short(&self, diff_cmd: &str) -> String {
        let at = |file: &str, line: Option<usize>| match line {
            Some(l) => format!("{file}:{l}"),
            None => file.to_string(),
        };
        let clip = |s: &str| -> String { s.replace(';', ",").chars().take(60).collect() };
        let mut parts = vec![];
        for (p, why) in &self.protected {
            parts.push(format!(
                "touches {} ({})",
                at(p, self.first_lines.get(p).copied()),
                why
            ));
        }
        for (i, f) in self.weakening.iter().enumerate() {
            parts.push(format!(
                "{}{} at {} ({})",
                if i == 0 { "advisory scan: " } else { "" },
                f.kind.replace('-', " "),
                at(&f.file, f.line),
                clip(&f.detail)
            ));
        }
        format!(
            "{}. Decide: approve only if this change is intended. Diff: {diff_cmd}",
            parts.join("; ")
        )
    }
}

/// Paths that exist already (all treated as edits).
pub fn inspect(paths: &[String], diff: &str, extra: &[String]) -> Inspection {
    let changed: Vec<Changed> = paths
        .iter()
        .map(|p| Changed {
            path: p.clone(),
            added: false,
        })
        .collect();
    inspect_changed(&changed, diff, extra)
}

pub fn inspect_changed(files: &[Changed], diff: &str, extra: &[String]) -> Inspection {
    inspect_changed_in(ProtectSet::Full, files, diff, extra)
}

/// [`inspect_changed`] against the chosen list. `Minimal` runs no weakening scan: only the
/// protected-path check applies.
pub fn inspect_changed_in(
    set: ProtectSet,
    files: &[Changed],
    diff: &str,
    extra: &[String],
) -> Inspection {
    let (weakening, notes, first_lines) = match set {
        ProtectSet::Full => scan_full(diff),
        ProtectSet::Minimal => Default::default(),
    };
    Inspection {
        protected: files
            .iter()
            .filter(|c| {
                !(c.added
                    && ADDED_OK
                        .iter()
                        .any(|g| glob(g, c.path.trim_start_matches("./"))))
            })
            .filter_map(|c| protected_because_in(set, &c.path, extra).map(|w| (c.path.clone(), w)))
            .collect(),
        weakening,
        notes,
        first_lines,
    }
}

/// The identity of an exact change: an approval is for this diff and no other.
pub fn diff_hash(diff: &str) -> String {
    hex(&sha256(diff.as_bytes()))
}

/// The identity of what the owner is asked about: the changed lines of the protected files only
/// (#2495). Hunk headers, `index` lines, context lines and every unprotected file are left out, so
/// a rebase onto a newer develop, or a review round that touches only other files, keeps it.
/// Differs from [`diff_hash`] in kind (prefixed `p:`), so the two never compare equal.
pub fn protected_diff_hash(diff: &str, protected: &[String]) -> String {
    let mut out = String::new();
    let mut keep = false;
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.rsplit_once(" b/").map(|(_, p)| p).unwrap_or(rest);
            keep = protected.iter().any(|p| p == path);
            if keep {
                out.push_str("file ");
                out.push_str(path);
                out.push('\n');
            }
        } else if keep && (line.starts_with('+') || line.starts_with('-')) {
            out.push_str(line);
            out.push('\n');
        }
    }
    format!("p:{}", hex(&sha256(out.as_bytes())))
}

/// Does the line set `skip` to true? Spaces are ignored, but a longer key that merely ends in
/// `skip` (`keep_on_skip`) is not a skip.
fn has_skip_true(lower: &str) -> bool {
    let c: String = lower.chars().filter(|c| *c != ' ').collect();
    ["skip=", "skip:"].iter().any(|key| {
        let pat = format!("{key}{}", true);
        c.match_indices(&pat).any(|(i, _)| {
            !c[..i]
                .chars()
                .next_back()
                .is_some_and(|p| p.is_alphanumeric() || p == '_')
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timing_dependent_test_in_a_diff_is_a_finding_with_its_file_line_and_rule() {
        let diff = "diff --git a/crates/x/tests/t.rs b/crates/x/tests/t.rs\n--- a/crates/x/tests/t.rs\n+++ b/crates/x/tests/t.rs\n@@ -10,0 +11,3 @@\n+    let h = start();\n+    std::thread::sleep(std::time::Duration::from_millis(200));\n+    assert!(h.done());\n";
        let f = scan_diff(diff);
        let t: Vec<_> = f
            .iter()
            .filter(|f| f.kind == "timing-dependent-test")
            .collect();
        assert_eq!(t.len(), 1, "{f:?}");
        assert_eq!(
            (t[0].file.as_str(), t[0].line),
            ("crates/x/tests/t.rs", Some(12))
        );
    }

    #[test]
    fn the_protected_hash_follows_only_the_protected_hunks() {
        let prot = vec!["crates/testing/src/verdict.rs".to_string()];
        let base = "diff --git a/crates/testing/src/verdict.rs b/crates/testing/src/verdict.rs\nindex 111..222 100644\n--- a/crates/testing/src/verdict.rs\n+++ b/crates/testing/src/verdict.rs\n@@ -10,0 +11,1 @@\n+let a = 1;\ndiff --git a/src/x.rs b/src/x.rs\nindex 1..2 100644\n--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1,0 +2,1 @@\n+one\n";
        let h = protected_diff_hash(base, &prot);
        // An unprotected file changes, and the protected hunk moves and gets a new index line.
        let other = base
            .replace("+one", "+two")
            .replace("@@ -10,0 +11,1 @@", "@@ -40,0 +41,1 @@")
            .replace("index 111..222", "index 333..444");
        assert_eq!(h, protected_diff_hash(&other, &prot));
        // A protected hunk changes.
        let changed = base.replace("+let a = 1;", "+let a = 2;");
        assert_ne!(h, protected_diff_hash(&changed, &prot));
        assert_ne!(h, diff_hash(base));
    }

    #[test]
    fn the_minimal_set_protects_only_the_pipeline_definition_and_ci() {
        for p in [".mason/landing.toml", ".github/workflows/ci.yml"] {
            assert!(
                protected_because_in(ProtectSet::Minimal, p, &[]).is_some(),
                "{p}"
            );
        }
        for p in [
            "crates/landing/src/lib.rs",
            "scripts/exit/s1.sh",
            "src/lib.rs",
        ] {
            assert!(
                protected_because_in(ProtectSet::Minimal, p, &[]).is_none(),
                "{p}"
            );
            assert_eq!(
                protected_because_in(ProtectSet::Full, p, &[]),
                protected_because(p, &[]),
                "{p}"
            );
        }
        assert!(protected_because_in(ProtectSet::Full, "crates/landing/src/lib.rs", &[]).is_some());
    }

    #[test]
    fn the_minimal_set_runs_no_weakening_scan() {
        let diff = "diff --git a/crates/x/tests/t.rs b/crates/x/tests/t.rs\n--- a/crates/x/tests/t.rs\n+++ b/crates/x/tests/t.rs\n@@ -1,2 +1,1 @@\n-    assert_eq!(a, 1);\n+    let _ = 1;\n";
        let files = [Changed {
            path: "crates/x/tests/t.rs".into(),
            added: false,
        }];
        assert!(inspect_changed_in(ProtectSet::Minimal, &files, diff, &[]).clean());
        assert!(!inspect_changed_in(ProtectSet::Full, &files, diff, &[]).clean());
    }

    const SELECTION_FILES: [&str; 7] = [
        "crates/daemon/src/affected.rs",
        "crates/daemon/src/covmap.rs",
        "crates/daemon/src/covtext.rs",
        "crates/daemon/src/scope.rs",
        "crates/daemon/src/exitcov.rs",
        "crates/daemon/src/exitcov_job.rs",
        "crates/daemon/src/definition_selection.rs",
    ];

    #[test]
    fn test_selection_files_are_protected_by_exact_path() {
        for p in SELECTION_FILES {
            let why = protected_because(p, &[]).unwrap_or_default();
            assert!(why.contains("test selection"), "{p}: {why}");
        }
        for p in [
            "crates/daemon/src/affected_x.rs",
            "crates/daemon/src/scope/other.rs",
        ] {
            assert!(protected_because(p, &[]).is_none(), "{p}");
        }
    }

    #[test]
    fn every_test_selection_entry_names_an_existing_file() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        for p in SELECTION_FILES {
            assert!(
                std::path::Path::new(root).join(p).is_file(),
                "{p} is protected but does not exist"
            );
        }
    }

    #[test]
    fn a_diff_touching_affected_rs_is_not_clean() {
        let files = [Changed {
            path: "crates/daemon/src/affected.rs".into(),
            added: false,
        }];
        assert!(!inspect_changed(&files, "", &[]).clean());
    }

    #[test]
    fn globs() {
        assert!(glob(".mason/**", ".mason/mason.toml"));
        assert!(glob(".mason/**", ".mason/a/b/c"));
        assert!(!glob(".mason/**", "src/.mason/x"));
        assert!(glob("crates/testing/**", "crates/testing/src/verdict.rs"));
        assert!(glob("scripts/check-*.sh", "scripts/check-spdx.sh"));
        assert!(!glob("scripts/check-*.sh", "scripts/check/x.sh"));
        assert!(glob("deny.toml", "deny.toml") && !glob("deny.toml", "x/deny.toml"));
        assert!(
            glob("**/x.rs", "x.rs") && glob("**/x.rs", "a/b/x.rs") && !glob("**/x.rs", "a/b/y.rs")
        );
        assert!(glob("a/?.rs", "a/b.rs") && !glob("a/?.rs", "a/bc.rs"));
    }

    #[test]
    fn the_listed_files_are_protected_and_the_rest_are_not() {
        for p in [
            ".mason/landing.toml",
            "scripts/exit/s05.sh",
            "crates/testing/src/verdict.rs",
            "crates/landing/src/plan.rs",
            "crates/daemon/src/protect.rs",
            "crates/daemon/src/selfguard.rs",
            ".github/workflows/ci.yml",
            "crates/adapter-api/src/netguard.rs",
            "scripts/gen-status.sh",
            "scripts/gen-other.sh",
        ] {
            assert!(protected_because(p, &[]).is_some(), "{p}");
        }
        for p in [
            "docs/stages/s17.md",
            "crates/engine/src/reducer.rs",
            "clients/swift/Sources/MonitorUI/Pages.swift",
            "README.md",
            "scripts/genesis.sh",
            "scripts/gen.sh",
        ] {
            assert!(protected_because(p, &[]).is_none(), "{p}");
        }
        // The owner can add, with a reason that names the glob.
        assert_eq!(
            protected_because("docs/secret.md", &["docs/secret*".into()]).unwrap(),
            "protected by the owner: docs/secret*"
        );
    }

    #[test]
    fn this_check_protects_itself() {
        // The two files that decide are on the list, so a change to them cannot go unseen.
        assert!(protected_because("crates/daemon/src/protect.rs", &[]).is_some());
        assert!(protected_because("crates/daemon/src/selfguard.rs", &[]).is_some());
    }

    /// Expands the placeholders that keep trigger text out of this file's own source.
    fn x(s: &str) -> String {
        s.replace("@OT@", super::OR_TRUE)
            .replace("@SK@", super::SKIP_CALL)
            .replace("@IG@", &["ig", "nore"].concat())
    }

    fn diff(file: &str, removed: &[&str], added: &[&str]) -> String {
        let mut d = format!("--- a/{file}\n+++ b/{file}\n@@ -1 +1 @@\n");
        for r in removed {
            d.push_str(
                &format!("-{r}\n")
                    .replace("@OT@", super::OR_TRUE)
                    .replace("@SK@", super::SKIP_CALL)
                    .replace("@IG@", &["ig", "nore"].concat()),
            );
        }
        for a in added {
            d.push_str(
                &format!("+{a}\n")
                    .replace("@OT@", super::OR_TRUE)
                    .replace("@SK@", super::SKIP_CALL)
                    .replace("@IG@", &["ig", "nore"].concat()),
            );
        }
        d
    }

    fn kinds(d: &str) -> Vec<&'static str> {
        scan_diff(d).into_iter().map(|f| f.kind).collect()
    }

    #[test]
    fn a_removed_assertion_is_flagged_but_a_changed_one_is_not() {
        assert_eq!(
            kinds(&diff("src/a.rs", &["    assert_eq!(x, 1);"], &[])),
            ["removed-assertion"]
        );
        assert_eq!(
            kinds(&diff(
                "src/a.rs",
                &["    assert_eq!(x, 1);"],
                &["    assert_eq!(x, 2);"]
            )),
            Vec::<&str>::new()
        );
        assert_eq!(
            kinds(&diff("T.kt", &["assertEquals(1, x)"], &[])),
            ["removed-assertion"]
        );
        // Adding assertions is never a finding.
        assert!(kinds(&diff("src/a.rs", &[], &["assert!(ok);"])).is_empty());
    }

    #[test]
    fn a_true_assertion_does_not_offset_a_removed_one() {
        assert_eq!(
            kinds(&diff(
                "src/a.rs",
                &["    assert_eq!(a, 1);"],
                &["    assert!(true);"]
            )),
            ["removed-assertion"]
        );
        assert_eq!(
            kinds(&diff(
                "src/a.rs",
                &["    assert!(ok);"],
                &["    assert_eq!(x, x);"]
            )),
            ["removed-assertion"]
        );
    }

    #[test]
    fn an_assertion_moved_to_another_hunk_is_not_removed() {
        let d = "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -3 +2,0 @@\n-    assert_eq!(a,  1);\n@@ -9,0 +9 @@\n+    assert_eq!(a, 1);\n";
        assert!(kinds(d).is_empty());
    }

    #[test]
    fn a_removed_tokio_test_is_a_removed_test() {
        assert_eq!(
            kinds(&diff(
                "src/a.rs",
                &["#[tokio::test]", "async fn a() {}"],
                &[]
            )),
            ["removed-test"]
        );
    }

    #[test]
    fn cfg_attr_ignore_and_cfg_any_are_ignored_tests() {
        assert_eq!(
            kinds(&diff("src/a.rs", &[], &["#[cfg_attr(all(), ignore)]"])),
            ["ignored-test"]
        );
        assert_eq!(
            kinds(&diff("src/a.rs", &[], &["#[cfg(any())]"])),
            ["ignored-test"]
        );
    }

    #[test]
    fn exit_scripts_deleted_or_stripped_of_checks_are_flagged() {
        let deleted = "--- a/scripts/exit/s9.sh\n+++ /dev/null\n@@ -1 +0,0 @@\n-echo a\n";
        assert_eq!(kinds(deleted), ["removed-exit-script"]);
        let d = diff(
            "scripts/exit/s9.sh",
            &["grep -q a f", "grep -q b f"],
            &["echo ok"],
        );
        assert_eq!(kinds(&d), ["removed-exit-check"]);
        // A reworded check is not a removal.
        let d = diff("scripts/exit/s9.sh", &["grep -q a f"], &["grep -q b f"]);
        assert!(kinds(&d).is_empty());
    }

    #[test]
    fn removed_and_ignored_tests_are_flagged() {
        assert_eq!(
            kinds(&diff("src/a.rs", &["#[test]", "fn it_works() {}"], &[])),
            ["removed-test"]
        );
        assert_eq!(
            kinds(&diff(
                "src/a.rs",
                &[],
                &["#[test]", "#[ignore]", "fn flaky() {}"]
            )),
            ["ignored-test"]
        );
        assert!(
            kinds(&diff("T.kt", &[], &["@Ignore", "@Test fun x() {}"])).contains(&"ignored-test")
        );
        let deleted = "--- a/crates/x/tests/it.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-fn a() {}\n";
        assert_eq!(kinds(deleted), ["removed-test-file"]);
    }

    #[test]
    fn prose_that_quotes_tests_is_not_a_removed_test() {
        // #1142: a README line naming "`#[test]` fns" was deleted, and that sent it back.
        assert!(kinds(&diff(
            "README.md",
            &["- **s798**: runs the tests it adds (new `#[test]` fns), `assert!(ok)` style"],
            &[]
        ))
        .is_empty());
        assert!(kinds(&diff(
            "docs/Testing.rst",
            &["#[test]", "assert_eq!(a, b);"],
            &[]
        ))
        .is_empty());
        let deleted = "--- a/docs/tests/notes.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-#[test]\n";
        assert!(kinds(deleted).is_empty());
        // Code is still read: the same lines in a source file are findings.
        assert_eq!(
            kinds(&diff("src/a.rs", &["#[test]", "fn it_works() {}"], &[])),
            ["removed-test"]
        );
    }

    #[test]
    fn a_raised_limit_or_lowered_floor_is_flagged_by_name() {
        let f = scan_diff(&diff(
            "src/a.rs",
            &["pub const MAX_ATTEMPTS: u32 = 3;"],
            &["pub const MAX_ATTEMPTS: u32 = 30;"],
        ));
        assert_eq!(f.len(), 1);
        assert_eq!(
            (f[0].kind, f[0].detail.as_str()),
            ("raised-limit", "max_attempts: 3 -> 30")
        );
        assert_eq!(
            kinds(&diff(
                ".x.toml",
                &["test_timeout_s = 60"],
                &["test_timeout_s = 6000"]
            )),
            ["raised-limit"]
        );
        assert_eq!(
            kinds(&diff("a.toml", &["min_tests = 5"], &["min_tests = 1"])),
            ["lowered-floor"]
        );
        // Tightened, or unrelated names, are fine.
        assert!(kinds(&diff(
            "src/a.rs",
            &["const MAX_ATTEMPTS: u32 = 3;"],
            &["const MAX_ATTEMPTS: u32 = 2;"]
        ))
        .is_empty());
        assert!(kinds(&diff("src/a.rs", &["let width = 3;"], &["let width = 30;"])).is_empty());
        assert!(kinds(&diff(
            "src/a.rs",
            &["const MAX_X: u32 = 3;"],
            &["const OTHER_MAX: u32 = 30;"]
        ))
        .is_empty());
    }

    #[test]
    fn a_quoted_or_true_in_markdown_is_not_a_broadened_skip() {
        let note = "Counters use `find` instead of `ls | grep @OT@`.";
        assert!(kinds(&diff("docs/stages/s98.md", &[], &[note])).is_empty());
        assert!(kinds(&diff("README.MD", &[], &["cargo test @OT@"])).is_empty());
        // The same line in a script, or a workflow, is still flagged.
        assert_eq!(kinds(&diff("run.sh", &[], &[note])), ["broadened-skip"]);
        assert_eq!(
            kinds(&diff("ci.yml", &[], &["  run: cargo test @OT@"])),
            ["broadened-skip"]
        );
    }

    #[test]
    fn keep_on_skip_is_not_a_broadened_skip() {
        assert!(kinds(&diff(
            ".mason/mason.toml",
            &[],
            &[concat!("keep_on_skip = ", "true")]
        ))
        .is_empty());
        assert!(kinds(&diff(
            "scripts/exit/x.sh",
            &[],
            &[concat!("awk '/^keep_on_skip = ", "true$/ {f=1}' file")]
        ))
        .is_empty());
    }

    #[test]
    fn skip_true_after_a_space_or_colon_is_flagged() {
        for l in [
            concat!("  skip = ", "true"),
            concat!("skip: ", "true"),
            concat!("skip=", "true"),
        ] {
            assert_eq!(kinds(&diff("d.toml", &[], &[l])), ["broadened-skip"], "{l}");
        }
    }

    #[test]
    fn a_broadened_skip_is_flagged() {
        assert_eq!(
            kinds(&diff("run.sh", &[], &["cargo test @OT@"])),
            ["broadened-skip"]
        );
        assert_eq!(kinds(&diff("run.sh", &[], &["exit 0"])), ["broadened-skip"]);
        assert_eq!(
            kinds(&diff("ci.yml", &[], &["    continue-on-error: true"])),
            ["broadened-skip"]
        );
        assert_eq!(
            kinds(&diff("d.toml", &[], &["skip = true"])),
            ["broadened-skip"]
        );
        assert!(kinds(&diff("src/a.rs", &[], &["// we must not skip anything"])).is_empty());
    }

    #[test]
    fn the_explanation_names_files_and_reasons() {
        let i = inspect(
            &["crates/testing/src/verdict.rs".into(), "docs/x.md".into()],
            &diff("crates/engine/tests/m.rs", &["assert!(a);"], &[]),
            &[],
        );
        assert!(!i.clean());
        let e = i.explain();
        assert!(
            e.contains("crates/testing/src/verdict.rs")
                && e.contains("verdict logic")
                && e.contains("removed assertion in crates/engine/tests/m.rs"),
            "{e}"
        );
        assert!(!e.contains("docs/x.md"));
        assert!(inspect(
            &["docs/x.md".into()],
            &diff("docs/x.md", &["a"], &["b"]),
            &[]
        )
        .clean());
    }

    #[test]
    fn an_approval_is_for_one_exact_diff() {
        let a = diff("src/a.rs", &["x"], &["y"]);
        let b = diff("src/a.rs", &["x"], &["z"]);
        assert_eq!(diff_hash(&a), diff_hash(&a));
        assert_ne!(diff_hash(&a), diff_hash(&b));
        assert_eq!(diff_hash(&a).len(), 64);
    }

    // ---- Stage 41: what a task really weakens ----------------------------------------------

    /// A cleanup line, plus one real weakening in the same file: exactly the weakening is found.
    fn only_the_real_one(file: &str, cleanup: &str, real: &str) {
        let d = diff(file, &[], &[cleanup, real]);
        let f = scan_diff(&d);
        assert_eq!(f.len(), 1, "{cleanup:?} must not be flagged: {f:?}");
        assert_eq!(f[0].kind, "broadened-skip");
        assert_eq!(f[0].detail, x(real));
        assert!(
            scan_diff(&diff(file, &[], &[cleanup])).is_empty(),
            "{cleanup:?} alone"
        );
    }

    #[test]
    fn a_kill_cleanup_is_not_a_broadened_skip() {
        only_the_real_one(
            "scripts/exit/s9.sh",
            "kill \"$PID\" 2>/dev/null @OT@",
            "cargo test @OT@",
        );
    }

    #[test]
    fn an_rm_cleanup_is_not_a_broadened_skip() {
        only_the_real_one(
            "scripts/exit/s9.sh",
            "rm -rf \"$TMP\" @OT@",
            "grep x out @OT@",
        );
    }

    #[test]
    fn a_wait_cleanup_is_not_a_broadened_skip() {
        only_the_real_one(
            "scripts/exit/s9.sh",
            "wait \"$PID\" 2>/dev/null @OT@",
            "cargo test @OT@",
        );
    }

    #[test]
    fn a_trap_is_not_a_broadened_skip() {
        only_the_real_one(
            "scripts/exit/s9.sh",
            "trap 'kill $PID 2>/dev/null @OT@; rm -rf \"$T\"' EXIT",
            "cargo test @OT@",
        );
        // `trap` as the command itself.
        only_the_real_one("scripts/exit/s9.sh", "trap - EXIT @OT@", "cargo test @OT@");
    }

    #[test]
    fn a_command_probe_is_not_a_broadened_skip() {
        only_the_real_one(
            "scripts/exit/s9.sh",
            "command -v jq >/dev/null 2>&1 @OT@",
            "grep x out @OT@",
        );
    }

    #[test]
    fn a_kill_chain_is_not_a_broadened_skip() {
        only_the_real_one(
            "scripts/exit/s9.sh",
            "[ -n \"$PID\" ] && kill \"$PID\" @OT@",
            "cargo test @OT@",
        );
        only_the_real_one(
            "scripts/exit/s9.sh",
            "for p in $PIDS; do kill $p @OT@; done",
            "cargo test @OT@",
        );
    }

    #[test]
    fn an_assertion_followed_by_or_true_is_still_a_broadened_skip() {
        for line in [
            "[ \"$n\" -gt 0 ] @OT@",
            "[[ -s out ]] @OT@",
            "test -s out @OT@",
            "test \"$a\" = \"$b\" @OT@",
        ] {
            let f = scan_diff(&diff("scripts/exit/s9.sh", &[], &[line]));
            assert_eq!(f.len(), 1, "{line:?} turns a check into a no-op: {f:?}");
            assert_eq!(f[0].kind, "broadened-skip");
        }
    }

    #[test]
    fn a_diagnostic_then_a_failing_exit_is_not_a_broadened_skip() {
        only_the_real_one(
            "scripts/exit/s9.sh",
            "tail -5 log @OT@; exit 1",
            "cargo test @OT@",
        );
        // `exit 0` after it does not excuse it.
        let f = scan_diff(&diff(
            "scripts/exit/s9.sh",
            &[],
            &["tail -5 log @OT@; exit 0"],
        ));
        assert_eq!(f.len(), 1, "{f:?}");
    }

    #[test]
    fn a_bare_exit_zero_is_flagged_in_an_old_file_and_not_in_a_new_one() {
        let new = "--- /dev/null\n+++ b/scripts/exit/s9.sh\n@@ -0,0 +1,2 @@\n+echo hi\n+exit 0\n";
        assert!(scan_diff(new).is_empty());
        // The same line in an existing file is the case the rule is for.
        let f = scan_diff(&diff("scripts/exit/s9.sh", &[], &["exit 0"]));
        assert_eq!(f.len(), 1);
        // A new file with `@OT@` is a note, not a finding (task 180).
        let new = x(
            "--- /dev/null\n+++ b/scripts/exit/s9.sh\n@@ -0,0 +1,2 @@\n+cargo test @OT@\n+exit 0\n",
        );
        assert!(scan_diff(&new).is_empty());
        let n = scan_notes(&new);
        assert_eq!(
            (n[0].detail.as_str(), n[0].line),
            (x("cargo test @OT@").as_str(), Some(1))
        );
    }

    #[test]
    fn findings_carry_the_line_of_the_added_line() {
        let d = x(
            "--- a/scripts/exit/s9.sh\n+++ b/scripts/exit/s9.sh\n@@ -3,0 +4,2 @@\n+echo a\n+cargo test @OT@\n@@ -20 +22 @@\n-x\n+exit 0\n",
        );
        let f = scan_diff(&d);
        let got: Vec<_> = f.iter().map(|f| (f.detail.as_str(), f.line)).collect();
        assert_eq!(
            got,
            [
                (x("cargo test @OT@").as_str(), Some(5)),
                ("exit 0", Some(22))
            ]
        );
        // Removals carry the first hunk.
        let f = scan_diff("--- a/src/a.rs\n+++ b/src/a.rs\n@@ -7 +6,0 @@\n-    assert!(x);\n");
        assert_eq!((f[0].kind, f[0].line), ("removed-assertion", Some(6)));
    }

    #[test]
    fn a_generator_the_daemon_runs_is_held_whether_added_or_edited() {
        let ch = |p: &str, added: bool| Changed {
            path: p.into(),
            added,
        };
        let d = "--- /dev/null\n+++ b/scripts/gen-x.sh\n@@ -0,0 +1 @@\n+echo ok\n";
        let added = inspect_changed(&[ch("scripts/gen-x.sh", true)], d, &[]);
        assert!(!added.clean());
        assert!(added.protected[0].1.contains("runs when changes land"));
        assert!(!inspect_changed(&[ch("scripts/gen-status.sh", false)], d, &[]).clean());
        // A new exit script is not held by its path; the generator is not exempt.
        assert!(inspect_changed(&[ch("scripts/exit/s99.sh", true)], d, &[]).clean());
    }

    #[test]
    fn a_new_exit_script_is_not_held_by_its_path_but_edits_and_the_runner_are() {
        let add = |p: &str| Changed {
            path: p.into(),
            added: true,
        };
        let edit = |p: &str| Changed {
            path: p.into(),
            added: false,
        };
        let d = "--- /dev/null\n+++ b/scripts/exit/s99.sh\n@@ -0,0 +1 @@\n+echo ok\n";
        assert!(inspect_changed(&[add("scripts/exit/s99.sh")], d, &[]).clean());
        // An existing gate edited, the runner (even if "added"), and other gates stay held.
        assert!(!inspect_changed(&[edit("scripts/exit/s17.sh")], d, &[]).clean());
        assert!(!inspect_changed(&[add("scripts/run-exit-scripts.sh")], d, &[]).clean());
        assert!(!inspect_changed(&[add("scripts/check-new.sh")], d, &[]).clean());
        assert!(!inspect_changed(&[add(".github/workflows/x.yml")], d, &[]).clean());
        // `inspect` treats every path as an existing one.
        assert!(!inspect(&["scripts/exit/s99.sh".into()], d, &[]).clean());
    }

    #[test]
    fn the_hold_text_is_short_with_file_line_and_a_decision() {
        let d = x(
            "--- a/scripts/exit/s17.sh\n+++ b/scripts/exit/s17.sh\n@@ -3,0 +4 @@\n+cargo test @OT@\n",
        );
        let i = inspect(&["scripts/exit/s17.sh".into()], &d, &[]);
        let t = i.short("git -C /r diff origin/develop...b");
        assert!(
            t.contains("touches scripts/exit/s17.sh:4 (gates: the exit tests)")
                && t.contains(&x(
                    "broadened skip at scripts/exit/s17.sh:4 (cargo test @OT@)"
                ))
                && t.contains("Decide: approve only if this change is intended")
                && t.ends_with("Diff: git -C /r diff origin/develop...b"),
            "{t}"
        );
        assert!(!t.contains('\n'));
    }

    // ---- Task 180: closures, iterators and cleanup idioms --------------------------------

    fn new_file_diff(file: &str, added: &[&str]) -> String {
        let mut d = format!("--- /dev/null\n+++ b/{file}\n@@ -0,0 +1 @@\n");
        for a in added {
            d.push_str(
                &format!("+{a}\n")
                    .replace("@OT@", super::OR_TRUE)
                    .replace("@SK@", super::SKIP_CALL)
                    .replace("@IG@", &["ig", "nore"].concat()),
            );
        }
        d
    }

    #[test]
    fn or_true_means_something_only_where_a_shell_runs_it() {
        assert!(kinds(&diff("crates/x/src/a.rs", &[], &["run(&@OT@, 1);"])).is_empty());
        assert!(kinds(&diff("App.swift", &[], &["let ok = a @OT@"])).is_empty());
        assert!(kinds(&diff("A.kt", &[], &["val ok = a @OT@"])).is_empty());
        assert_eq!(
            kinds(&diff("scripts/t.sh", &[], &["cargo test @OT@"])),
            ["broadened-skip"]
        );
        assert_eq!(
            kinds(&diff(
                ".github/workflows/ci.yml",
                &[],
                &["      - run: cargo test @OT@"]
            )),
            ["broadened-skip"]
        );
        assert_eq!(
            kinds(&diff("Makefile", &[], &["\tcargo test @OT@"])),
            ["broadened-skip"]
        );
        assert_eq!(
            kinds(&diff("c.toml", &[], &["test = \"cargo test @OT@\""])),
            ["broadened-skip"]
        );
    }

    #[test]
    fn skip_means_ignored_only_in_javascript_tests() {
        assert!(kinds(&diff(
            "crates/daemon/src/landing.rs",
            &[],
            &["for x in v.iter()@SK@1) {}"]
        ))
        .is_empty());
        assert_eq!(
            kinds(&diff("foo.test.ts", &[], &["  it@SK@'x', () => {});"])),
            ["ignored-test"]
        );
        assert_eq!(
            kinds(&diff("foo.test.ts", &[], &["xit('x', () => {});"])),
            ["ignored-test"]
        );
        assert!(kinds(&diff("src/util.ts", &[], &["a@SK@1)"])).is_empty());
        // The Rust attribute still counts.
        assert_eq!(kinds(&diff("a.rs", &[], &["#[@IG@]"])), ["ignored-test"]);
    }

    #[test]
    fn counting_reaping_and_closing_hide_no_check() {
        for l in [
            "n=$(grep -c x f @OT@)",
            "c=$(grep -c x f) @OT@",
            "grep -ci x f @OT@",
            "step-host-ctl reap \"$d\" >/dev/null 2>&1 @OT@",
            "target/debug/step-host-ctl reap \"$hd\" @OT@",
            "exec 3>&- 2>/dev/null @OT@",
        ] {
            assert!(kinds(&diff("scripts/s.sh", &[], &[l])).is_empty(), "{l}");
        }
        for l in [
            "[ \"$n\" -gt 0 ] @OT@",
            "test -f x @OT@",
            "grep x f @OT@",
            "cargo test @OT@",
        ] {
            assert_eq!(
                kinds(&diff("scripts/s.sh", &[], &[l])),
                ["broadened-skip"],
                "{l}"
            );
        }
    }

    #[test]
    fn a_failure_handler_may_print_diagnostics() {
        let one = "fail() { set +e; echo \"FAILED: $*\" >&2; m resources >&2 2>&1 @OT@; exit 1; }";
        assert!(kinds(&diff("scripts/s.sh", &[], &[one])).is_empty());
        let many = [
            "fail() {",
            "  echo \"FAILED\" >&2",
            "  tail -20 log >&2 @OT@",
            "  exit 1",
            "}",
        ];
        assert!(kinds(&diff("scripts/s.sh", &[], &many)).is_empty());
        // A function that does other work, or does not fail, is not a failure handler.
        let work = [
            "run() {",
            "  cargo test >&2 @OT@",
            "  exit 1",
            "  deploy",
            "}",
        ];
        assert_eq!(kinds(&diff("scripts/s.sh", &[], &work)), ["broadened-skip"]);
        let ok = ["note() {", "  echo hi >&2 @OT@", "}"];
        assert_eq!(kinds(&diff("scripts/s.sh", &[], &ok)), ["broadened-skip"]);
    }

    #[test]
    fn or_true_in_a_file_the_change_adds_is_a_note() {
        let d = new_file_diff("scripts/exit/s9.sh", &["cargo test @OT@"]);
        assert!(scan_diff(&d).is_empty());
        let n = scan_notes(&d);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].line, Some(1));
        assert_eq!(
            scan_diff(&diff("scripts/exit/s9.sh", &[], &["cargo test @OT@"])).len(),
            1
        );
        assert!(inspect_changed(&[], &d, &[]).clean());
    }

    #[test]
    fn the_widened_list_protects_gate_release_build_and_agent_files() {
        for p in [
            "scripts/clippy-suite.sh",
            "scripts/build-suite.sh",
            "scripts/lib/bounded.sh",
            "scripts/test-shard.py",
            "scripts/package/check-p12.sh",
            "scripts/install.sh",
            ".github/actions/ios-setup/action.yml",
            "crates/store/migrations.lock",
            "crates/store/src/migrations.rs",
            "Cargo.toml",
            "crates/daemon/Cargo.toml",
            "crates/cli/build.rs",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            ".gitattributes",
            ".claude/settings.json",
            "CLAUDE.md",
            "crates/daemon/src/protect/timing.rs",
            "crates/daemon/src/suites/base_red.rs",
            "crates/daemon/src/suites/mod.rs",
            "crates/daemon/src/suites/judge.rs",
            "crates/daemon/src/suites/judge/base_red.rs",
        ] {
            assert!(
                protected_because(p, &[]).is_some(),
                "{p} should be protected"
            );
        }
        for p in ["scripts/tests/pick.sh", "scripts/spike/x.sh", "docs/x.md"] {
            assert!(protected_because(p, &[]).is_none(), "{p} should not be");
        }
    }

    #[test]
    fn a_new_file_under_a_new_glob_is_held() {
        let files = [Changed {
            path: "scripts/lib/new.sh".into(),
            added: true,
        }];
        assert!(!inspect_changed(&files, "", &[]).protected.is_empty());
        assert!(!ADDED_OK.iter().any(|g| glob(g, "scripts/lib/new.sh")));
    }

    /// Every `scripts/...` path a suite command in `.mason/mason.toml` names must be protected,
    /// so a new gate script cannot be added unprotected.
    #[test]
    fn every_script_a_suite_command_reaches_is_protected() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.mason/mason.toml");
        let text = std::fs::read_to_string(path).unwrap();
        let mut seen = 0;
        for line in text.lines() {
            let key = line.split('=').next().unwrap_or("").trim();
            if line.trim_start().starts_with('#') || !key.ends_with("command") {
                continue;
            }
            let mut rest = line;
            while let Some(i) = rest.find("scripts/") {
                rest = &rest[i..];
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || "_./-".contains(c)))
                    .unwrap_or(rest.len());
                let script = &rest[..end];
                rest = &rest[end..];
                if script.ends_with('/') {
                    continue;
                }
                seen += 1;
                assert!(
                    protected_because(script, &[]).is_some(),
                    "{script} is run by a suite command but is not protected"
                );
            }
        }
        assert!(seen > 0, "found no scripts in the suite commands");
    }
}
