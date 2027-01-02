// SPDX-License-Identifier: GPL-3.0-or-later

use crate::glob;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// When the tier budgets are off (`impact_brake`, decision 2806). A key left out is a condition
/// not checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImpactBrake {
    /// The coverage map is older than this.
    pub map_age: Option<Duration>,
    /// More than this percent of the map's entries are stale.
    pub stale_pct: Option<u32>,
    /// No green full test and no whole batch for this long.
    pub no_green: Option<Duration>,
    /// More open debts than this.
    pub debts: Option<u32>,
}

/// The tiers `impact_budget` may name.
pub const IMPACT_BUDGET_TIERS: [&str; 2] = ["c2", "c3"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParserKind {
    Junit,
    Tap,
    Xctest,
    SwiftTesting,
    Nextest,
    Pytest,
    Gradle,
    Playwright,
    Cucumber,
    Regex,
}

impl ParserKind {
    pub const ALL: [ParserKind; 10] = [
        ParserKind::Junit,
        ParserKind::Tap,
        ParserKind::Xctest,
        ParserKind::SwiftTesting,
        ParserKind::Nextest,
        ParserKind::Pytest,
        ParserKind::Gradle,
        ParserKind::Playwright,
        ParserKind::Cucumber,
        ParserKind::Regex,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ParserKind::Junit => "junit",
            ParserKind::Tap => "tap",
            ParserKind::Xctest => "xctest",
            ParserKind::SwiftTesting => "swift-testing",
            ParserKind::Nextest => "nextest",
            ParserKind::Pytest => "pytest",
            ParserKind::Gradle => "gradle",
            ParserKind::Playwright => "playwright",
            ParserKind::Cucumber => "cucumber",
            ParserKind::Regex => "regex",
        }
    }

    pub fn from_name(s: &str) -> Option<ParserKind> {
        ParserKind::ALL.into_iter().find(|p| p.name() == s)
    }
}

/// A command, a result parser, a minimum test count, resources, artifacts and
/// a progress source (Part 8).
#[derive(Clone, Debug, PartialEq)]
pub struct Suite {
    pub name: String,
    pub command: String,
    /// Run first, holding one `compile` slot, which it gives back before `command` runs
    /// (decision 0130, per suite). Suites with the same build command share one build.
    pub build: Option<String>,
    pub parser: ParserKind,
    /// `parser = "plugin:<name>"`: the output is read by the approved extension that provides
    /// `parser:<name>` instead of a built-in parser (`parser` above is then unused). The
    /// verdict is judged from the cases it returns exactly as for a built-in parser.
    pub plugin_parser: Option<String>,
    /// At least this many tests must execute (and never fewer than one).
    pub min_tests: u32,
    /// Display unit for parsed cases. Only "tests" contributes to test totals.
    pub unit: String,
    pub level: String,
    /// Resources it holds while it runs, like `compile = 1`.
    pub uses: BTreeMap<String, u32>,
    /// The definition wrote `uses` for this suite, also as `uses = {}`. A `run_check` then asks
    /// for what the suite says rather than the test step's `test-suite`.
    pub uses_declared: bool,
    /// The environment it runs against; empty means the local machine.
    pub env: String,
    /// Read results from this file (relative to the worktree) instead of the
    /// command's output. JUnit and Playwright usually write one.
    pub results_file: Option<String>,
    /// Re-run only the failing tests: `{tests}` becomes their names. Without
    /// it a failing suite is re-run whole when checking for flakiness.
    pub rerun: Option<String>,
    /// Run the suite without the known-red tests: `{tests}` becomes their quoted names and
    /// `{skips}` becomes `--skip 'a' --skip 'b'` (for cargo, `{project_test} -- --exact {skips}`).
    /// Without it a known-red test runs and its failure is excused instead.
    pub skip: Option<String>,
    /// What `run_check` runs while a task is developed and the agent asks for what its change
    /// touches: `{packages}` becomes the `-p` list of the packages the diff touches and their
    /// dependents. The test step never runs it; it runs `command` whole.
    pub dev_command: Option<String>,
    /// The build of `dev_command` (also with `{packages}`); without it the suite's `build` runs.
    pub dev_build: Option<String>,
    /// The suite's fast unit tier: a command (no placeholders) that runs only the quick tests, in
    /// seconds to a minute. A landing batch whose every task had its testing skipped runs it after
    /// the build floor, so a bad merge of two green tasks is caught without the full run, which
    /// stays owed. Its failing tests are named by `fail_regex` (or the output's tail).
    pub fast_command: Option<String>,
    /// For the `regex` parser: lines matching `pass_regex` and `fail_regex`
    /// each count one test, named by the first capture group.
    pub pass_regex: Option<String>,
    /// For the `regex` parser: a pass line that also matches this is credited, not executed. The
    /// run answered it from a cache or another suite's run, so it never counts toward `min_tests`.
    pub credit_regex: Option<String>,
    pub fail_regex: Option<String>,
    pub timeout: Option<Duration>,
    /// `memory_limit_mb = 40000`: the most real memory one process of this suite (or of its
    /// build) may use, in MB, instead of the machine's `[memory] step_limit_mb`. 0: no limit.
    /// Held to three quarters of the memory of the machine that runs it.
    pub memory_limit_mb: Option<u64>,
    /// Files and directories worth keeping after a run.
    pub artifacts: Vec<String>,
    /// A file the suite appends progress to, for a monitor to show.
    pub progress: Option<String>,
    /// Where its tests live (globs). Used by the negative control.
    pub test_paths: Vec<String>,
    /// Run the command with stdout and stderr on a pseudo-terminal, so a test runner
    /// that block-buffers to a pipe writes line by line. Only how output is captured.
    pub pty: bool,
    /// How to run only the tests a change needs, in a task's test step (s386). The landing
    /// batch always runs `command` whole.
    pub narrow: Option<Narrow>,
    /// Set by the test step on the copy it runs narrowed: such a run is no proof the suite is
    /// green for the tree, so it records no evidence (never read from a definition).
    pub narrowed: bool,
    /// Set by the test step for a narrowed run whose pick names tests only (libtest filters, no
    /// whole target): the filters of the picked groups, apart from the smoke set. A narrowed run
    /// in which no executed test matches one of them proved nothing about the change (#2374).
    /// Never read from a definition file.
    pub selected_tests: Vec<String>,
    /// Set on the copy a step runs under the project's test groups: the picked tests it does not
    /// run, because their group does not run in the step or this tree already has them green.
    /// Such a run is narrowed and none of these names is evidence. Never read from a definition
    /// file.
    pub left_out: Vec<String>,
    /// Set on a landing run whose command does not carry `left_out`: a run on this Mac writes the
    /// names to a file for `scripts/test-shard.py`. Holds those of `left_out` that already
    /// passed; the rest were left out by the test groups. Never read from a definition file.
    pub left_by_file: Option<Vec<String>>,
    /// Set by the test step's base check for its run at the base commit (#3737): the base holds
    /// no workflow edit of the task, so placement does not restrict it for one. Never read from a
    /// definition file.
    pub base_run: bool,
    /// Set by the landing rerun of a cut-off run: tests that were running far past their recorded
    /// time at the kill. A split run gives them a shard of their own (decision 2463). Never read
    /// from a definition file.
    pub isolate: Vec<String>,
    /// In a task's test step, run `dev_command` for the changed crates and their dependents
    /// (s396), as `run_check` does. The landing batch runs `command` whole.
    pub narrow_packages: bool,
    /// A skip of the task's step or of all its testing leaves this suite running; only a skip
    /// that names the suite skips it.
    pub keep_on_skip: bool,
    /// How many exit scripts a landing run of this suite runs side by side (`jobs`, default 1):
    /// the runner gets it as `MASON_EXIT_JOBS`.
    pub jobs: u32,
    /// The suite only builds or lints and runs no test (`compile_only`): a `tests:all` debt (the
    /// fast track, a testing pause, Express) does not skip it, so what lands still compiles.
    pub compile_only: bool,
    /// The command picks its own tests from the change (`selects = "change"`): a task's green run
    /// of it proves what it ran, not the suite, so it records no suite green and pays no debt.
    pub selects_by_change: bool,
    /// The suite runs whole again after the test step (`whole_later`): the step then narrows
    /// harder, running only `narrow_smoke` plus the picked units where it would run whole.
    pub whole_later: Option<WholeLater>,
    /// After a lost step host, rerun only the cargo test executables whose `test result:` line
    /// the lost run did not reach (#621). A suite whose `dev_command` takes `{tests_for_change}`
    /// does it without this key.
    pub resume_after_loss: bool,
    /// `impact_budget = "20m"`: in a task's test step, the most recorded time the coverage map's
    /// extra (impact-selected) tests may add; the rest wait for the landing batch (decision 1667).
    /// Without it every impact pick runs.
    pub impact_budget: Option<Duration>,
    /// `impact_budget = { c2 = "5m", c3 = "2m" }` (decision 2806): the budget per tier of the
    /// change, keyed `c2` or `c3`. Only a change whose every path is C2 or C3 is budgeted, by the
    /// limit of its highest tier; a change with a C0 or C1 path, or no tier manifest, runs in full.
    pub impact_budget_tiers: BTreeMap<String, Duration>,
    /// `impact_brake = { map_age = "24h", stale_pct = 20, no_green = "36h", debts = 60 }`: while
    /// a condition holds, no budget applies and every pick runs.
    pub impact_brake: Option<ImpactBrake>,
    /// `remote = false` keeps the suite on this machine whatever the global switch says (#698).
    pub remote: bool,
    /// `github = false` rules GitHub Actions out and nothing else: a usable node may take the
    /// suite, otherwise it runs on this Mac. Together with `remote = false` the stricter one
    /// wins: the suite runs on this Mac. Default true.
    pub github: bool,
    /// `github_only = true`: the suite runs on GitHub Actions under every placement mode and
    /// never on this machine or a node, and a run GitHub hands back is not taken here either
    /// (its command refuses a machine without CI). Default false.
    pub github_only: bool,
    /// `runs_on = "macos-15"`: the runner kind when the suite runs on GitHub Actions; without
    /// it the project's `[remote_runs] runs_on`.
    pub runs_on: Option<String>,
    /// `shards = 8`: when the suite runs on GitHub Actions, split its whole `command` run across
    /// this many runners, balanced by recorded per-test times (#701). A local run ignores it.
    /// 0 and 1 mean one runner.
    pub shards: u32,
    /// What each shard's runner runs instead of `command`: it reads `.mason/run.json` and the
    /// `MASON_SHARD` variable, as `scripts/test-shard.py` does. Needed by `shards`.
    pub shard_command: Option<String>,
    /// Like `shard_command`, for a narrowed run: what each runner runs for its share of the tests
    /// `{tests_for_change}` picked, in the form of `dev_command` (#880). Without it, or when the
    /// pick is more than one whole test target, a narrowed run stays on one runner.
    pub dev_shard_command: Option<String>,
    /// `ci_jobs = ["test (ubuntu-latest, *)"]`: the CI jobs that together cover this suite
    /// (`*` matches any run of characters). When every one of them succeeded on one run of the
    /// base branch, the suite is recorded green at that run's commit (#774).
    pub ci_jobs: Vec<String>,
    /// `needs = ["xcodegen", "env:ANDROID_HOME"]`: what a machine must have to run the suite,
    /// a command found on a job's `PATH` or, after `env:`, a variable that is set. A node that
    /// does not report every one is not sent the suite (s1468). This Mac is not checked.
    pub needs: Vec<String>,
    /// `check = "build"` or `"unit"`: the suite belongs to that `run_check` name and to no other
    /// run. A project that names none keeps `run_check`'s one full check.
    pub check: Option<String>,
}

/// The `level` of a suite that checks the build for a system this pipeline mostly does not run on
/// (`windows-check`). A task's test step runs it but never waits long for it: with no runner in
/// time, or when GitHub fails, the step goes on without a verdict and the landing tier decides
/// (decision 4756).
pub const PORTABILITY_LEVEL: &str = "portability";

/// The longest a task's test step waits for a runner for a [`PORTABILITY_LEVEL`] suite.
pub const NO_RUNNER_CAP: Duration = Duration::from_secs(300);

impl Suite {
    /// How long a task's test step waits for a runner for this suite, for a project whose
    /// `[remote_runs] pickup_timeout` is `pickup`: at most [`NO_RUNNER_CAP`]. `None`: as long as
    /// for any suite. Landing's own run is not bounded by it.
    pub fn no_runner_wait(&self, pickup: Duration) -> Option<Duration> {
        (self.level == PORTABILITY_LEVEL).then(|| pickup.min(NO_RUNNER_CAP))
    }

    /// May a task's test step leave this suite to landing ([`Suite::no_runner_wait`])?
    pub fn may_be_left_to_landing(&self) -> bool {
        self.level == PORTABILITY_LEVEL
    }
}

/// The `run_check` names a suite's `check` key may take.
pub const CHECK_KINDS: &[&str] = &["build", "unit"];

/// The prefix of a `needs` entry that names an environment variable.
pub const NEED_ENV: &str = "env:";

/// Is `need` a form of `needs` MASON knows: a command name (letters, digits, `.`, `_`, `+` and
/// `-`, not starting with `-` or `.`), or `env:` and a variable name?
pub fn valid_need(need: &str) -> bool {
    if need.len() > 100 {
        return false;
    }
    match need.strip_prefix(NEED_ENV) {
        Some(v) => {
            v.bytes()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                && v.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        }
        None => {
            need.bytes()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
                && need
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
        }
    }
}

/// The `narrow_*` keys of a suite (s386): where its tests live, how one is named, and the
/// command that runs only some of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Narrow {
    /// The test files (a glob, relative to the worktree).
    pub tests: String,
    /// For a test file that is one unit: the prefix taken off its path before the path becomes
    /// its name (`/` to `.`, extension dropped).
    pub root: Option<String>,
    /// For a file holding many units: a regex whose matches start one each, named by its first
    /// capture group (an XCTest file's `class (\w+): XCTestCase`).
    pub split: Option<String>,
    /// The command with `{tests}`, which becomes `each` once per picked unit.
    pub command: String,
    /// One unit's part of `{tests}`, with `{}` its name (`--tests {}`).
    pub each: String,
    /// A changed path matching one of these runs the suite whole (build files, shared code).
    pub never: Vec<String>,
    /// Units added to every narrowed pick of a suite with `whole_later` (`narrow_smoke`), by
    /// name, as `each` takes them.
    pub smoke: Vec<String>,
    /// Star's per-test coverage map (`narrow_map`, #1522): a path to the map's JSON, `~` for
    /// the home directory, else relative to the worktree. Changed source lines that it lists
    /// pick the tests that run them; any other file is picked by name as before.
    pub map: Option<String>,
}

/// Where a suite runs whole after a task's test step (`whole_later`), so the step need not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WholeLater {
    /// In a landing tier (`batch`) of the project.
    Batch,
    /// On the base's CI, before the change lands.
    Ci,
}

impl WholeLater {
    pub fn name(self) -> &'static str {
        match self {
            WholeLater::Batch => "batch",
            WholeLater::Ci => "ci",
        }
    }

    pub fn from_name(s: &str) -> Option<WholeLater> {
        match s {
            "batch" => Some(WholeLater::Batch),
            "ci" => Some(WholeLater::Ci),
            _ => None,
        }
    }
}

impl Suite {
    /// This suite as run at the base commit: see [`Suite::base_run`].
    pub fn at_base(&self) -> Suite {
        Suite {
            base_run: true,
            ..self.clone()
        }
    }

    pub fn new(name: &str, command: &str, parser: ParserKind) -> Suite {
        Suite {
            name: name.into(),
            command: command.into(),
            build: None,
            parser,
            plugin_parser: None,
            memory_limit_mb: None,
            min_tests: 1,
            unit: "tests".into(),
            level: String::new(),
            uses: BTreeMap::new(),
            uses_declared: false,
            env: String::new(),
            results_file: None,
            rerun: None,
            skip: None,
            dev_command: None,
            dev_build: None,
            fast_command: None,
            pass_regex: None,
            credit_regex: None,
            fail_regex: None,
            timeout: None,
            artifacts: vec![],
            progress: None,
            test_paths: vec![],
            pty: false,
            narrow: None,
            narrowed: false,
            selected_tests: vec![],
            left_out: vec![],
            left_by_file: None,
            base_run: false,
            isolate: vec![],
            narrow_packages: false,
            keep_on_skip: false,
            jobs: 1,
            compile_only: false,
            selects_by_change: false,
            whole_later: None,
            resume_after_loss: false,
            impact_budget: None,
            impact_budget_tiers: BTreeMap::new(),
            impact_brake: None,
            remote: true,
            github: true,
            github_only: false,
            runs_on: None,
            shards: 0,
            shard_command: None,
            dev_shard_command: None,
            ci_jobs: vec![],
            needs: vec![],
            check: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvKind {
    /// The machine itself, with optional setup, health check and teardown.
    Local,
    /// A Docker Compose stack.
    Compose,
    /// One leased simulator, emulator or phone (Stage 25).
    Device(DeviceType),
}

/// Which sort of device an environment leases. The daemon turns this into the
/// pool capability `device:<name>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceType {
    IosSimulator,
    AndroidEmulator,
    IosDevice,
    AndroidDevice,
}

impl DeviceType {
    pub const ALL: [DeviceType; 4] = [
        DeviceType::IosSimulator,
        DeviceType::AndroidEmulator,
        DeviceType::IosDevice,
        DeviceType::AndroidDevice,
    ];

    pub fn name(self) -> &'static str {
        match self {
            DeviceType::IosSimulator => "ios-simulator",
            DeviceType::AndroidEmulator => "android-emulator",
            DeviceType::IosDevice => "ios-device",
            DeviceType::AndroidDevice => "android-device",
        }
    }

    pub fn from_name(s: &str) -> Option<DeviceType> {
        Self::ALL.into_iter().find(|t| t.name() == s)
    }
}

/// What a suite runs against, with lease, setup, health check and teardown.
/// Devices (Stage 25) lease one device per suite; the provider readies it, and
/// the commands here run on top with `MASON_DEVICE` set.
#[derive(Clone, Debug, PartialEq)]
pub struct Environment {
    pub name: String,
    pub kind: EnvKind,
    /// `type = "plugin:<name>"`: the approved extension that provides `environment:<name>`
    /// sets it up, checks its health and tears it down, instead of `setup`, `health` and
    /// `teardown` commands (`kind` is then `Local`).
    pub plugin: Option<String>,
    pub setup: Option<String>,
    pub health: Option<String>,
    pub teardown: Option<String>,
    /// Compose file (for `Compose`).
    pub file: Option<String>,
    /// For a device: the OS version it must start with ("17", "14").
    pub os: Option<String>,
    /// For a device: a glob its name must match (`*` any run, `?` one
    /// character), so a project leases only the devices meant for it. The
    /// `name` key in `[environment.*]`.
    pub device_name: Option<String>,
    /// For a device: globs on name or id it must not match, so a project
    /// keeps off devices another pipeline on the same machine uses.
    pub exclude: Vec<String>,
    /// Pool resources leased while it is up.
    pub uses: BTreeMap<String, u32>,
    pub health_timeout: Duration,
}

impl Environment {
    pub fn local(name: &str) -> Environment {
        Environment {
            name: name.into(),
            kind: EnvKind::Local,
            plugin: None,
            setup: None,
            health: None,
            teardown: None,
            file: None,
            os: None,
            device_name: None,
            exclude: vec![],
            uses: BTreeMap::new(),
            health_timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum When {
    /// While the agent works (`run_check`).
    Development,
    /// In the pipeline's test step.
    TestStep,
    /// Once per landing batch.
    Batch,
    /// On the base branch after landing.
    AfterLanding,
    /// On a timer.
    Schedule,
}

impl When {
    pub fn name(self) -> &'static str {
        match self {
            When::Development => "development",
            When::TestStep => "test_step",
            When::Batch => "batch",
            When::AfterLanding => "after_landing",
            When::Schedule => "schedule",
        }
    }
    pub fn from_name(s: &str) -> Option<When> {
        [
            When::Development,
            When::TestStep,
            When::Batch,
            When::AfterLanding,
            When::Schedule,
        ]
        .into_iter()
        .find(|w| w.name() == s)
    }
}

/// When a level runs. This grid is what the monitor edits (Part 18).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub level: String,
    pub when: BTreeSet<When>,
}

/// A pattern that marks a red as the machine's fault (no device, an expired
/// certificate), never the task's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub pattern: String,
    pub advice: String,
}

/// Path globs to suites. A path no glob names runs everything: the safe
/// outcome is the default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImpactMap {
    /// Plain entries: each adds its suites to the union.
    pub entries: Vec<(String, Vec<String>)>,
    /// Override entries (`{ suites = [...], override = true }`): for a path
    /// they match, the most specific ones replace every less specific entry.
    pub overrides: Vec<(String, Vec<String>)>,
}

/// How specific a glob is: the number of segments with no wildcard, then the
/// length of the literal prefix before the first wildcard character.
pub fn glob_specificity(glob: &str) -> (usize, usize) {
    let g = glob.trim_start_matches("./");
    let literal = g.split('/').filter(|s| !s.contains(['*', '?'])).count();
    let prefix = g.find(['*', '?']).unwrap_or(g.len());
    (literal, prefix)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Exactly these suites, in the order given.
    Some(Vec<String>),
    /// An unmapped path, so everything.
    All,
}

impl ImpactMap {
    /// The first of `paths` no glob names: the one that makes `select` run everything.
    pub fn first_unmapped<'a>(&self, paths: &'a [String]) -> Option<&'a str> {
        if self.entries.is_empty() {
            return paths.first().map(String::as_str);
        }
        paths
            .iter()
            .find(|p| {
                !(self.entries.iter().chain(&self.overrides)).any(|(g, _)| glob::matches(g, p))
            })
            .map(String::as_str)
    }

    /// The files of `files` no glob names, grouped by top-level directory
    /// (`.` for files at the root), in order.
    pub fn unmapped_by_dir(&self, files: &[String]) -> Vec<(String, Vec<String>)> {
        let mut out: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for f in files {
            if self.first_unmapped(std::slice::from_ref(f)).is_some() {
                let top = f.split_once('/').map_or(".", |(d, _)| d).to_string();
                out.entry(top).or_default().push(f.clone());
            }
        }
        out.into_iter().collect()
    }

    /// The suites a change to `paths` needs, out of `available` (in order).
    /// No changed paths selects nothing; any unmapped path selects all.
    pub fn select(&self, paths: &[String], available: &[String]) -> Selection {
        if self.entries.is_empty() && self.overrides.is_empty() && !paths.is_empty() {
            return Selection::All;
        }
        let mut wanted: BTreeSet<&str> = BTreeSet::new();
        for p in paths {
            let mut mapped = false;
            let best = self
                .overrides
                .iter()
                .filter(|(g, _)| glob::matches(g, p))
                .map(|(g, _)| glob_specificity(g))
                .max();
            if let Some(best) = best {
                mapped = true;
                for (g, suites) in &self.overrides {
                    if glob::matches(g, p) && glob_specificity(g) == best {
                        wanted.extend(suites.iter().map(String::as_str));
                    }
                }
            }
            for (g, suites) in &self.entries {
                if glob::matches(g, p) && best.is_none_or(|b| glob_specificity(g) >= b) {
                    mapped = true;
                    wanted.extend(suites.iter().map(String::as_str));
                }
            }
            if !mapped {
                return Selection::All;
            }
        }
        Selection::Some(
            available
                .iter()
                .filter(|s| wanted.contains(s.as_str()))
                .cloned()
                .collect(),
        )
    }
}

/// The testing part of a definition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Testing {
    pub suites: Vec<Suite>,
    pub environments: Vec<Environment>,
    pub bindings: Vec<Binding>,
    pub impact: ImpactMap,
    pub signatures: Vec<Signature>,
    /// Globs of the gate files (`[testing] gates`): the scripts the suite commands run. They run
    /// from a read-only copy of the base commit, not the task's worktree (#2380).
    pub gates: Vec<String>,
}

impl Testing {
    pub fn suite(&self, name: &str) -> Option<&Suite> {
        self.suites.iter().find(|s| s.name == name)
    }

    pub fn environment(&self, name: &str) -> Option<&Environment> {
        self.environments.iter().find(|e| e.name == name)
    }

    /// Suites whose level is bound to `when`. With no bindings at all every
    /// suite runs in the test step and nowhere else.
    pub fn bound(&self, when: When) -> Vec<&Suite> {
        if self.bindings.is_empty() {
            return if when == When::TestStep {
                self.suites.iter().collect()
            } else {
                vec![]
            };
        }
        self.suites
            .iter()
            .filter(|s| {
                self.bindings
                    .iter()
                    .any(|b| b.level == s.level && b.when.contains(&when))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> ImpactMap {
        ImpactMap {
            entries: vec![
                ("src/**".into(), vec!["unit".into()]),
                ("api/**".into(), vec!["unit".into(), "contract".into()]),
                ("docs/**".into(), vec![]),
            ],
            overrides: vec![],
        }
    }

    fn names(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn mapped_paths_select_their_suites_in_order() {
        let avail = names(&["unit", "contract", "e2e"]);
        assert_eq!(
            map().select(&names(&["src/a.rs", "api/x.rs"]), &avail),
            Selection::Some(names(&["unit", "contract"]))
        );
        assert_eq!(
            map().select(&names(&["docs/a.md"]), &avail),
            Selection::Some(vec![]),
            "mapped to nothing on purpose"
        );
    }

    fn ov(entries: &[(&str, &[&str])], overrides: &[(&str, &[&str])]) -> ImpactMap {
        let conv = |v: &[(&str, &[&str])]| {
            v.iter()
                .map(|(g, s)| (g.to_string(), names(s)))
                .collect::<Vec<_>>()
        };
        ImpactMap {
            entries: conv(entries),
            overrides: conv(overrides),
        }
    }

    #[test]
    fn an_empty_override_selects_nothing_under_a_broader_list() {
        let avail = names(&["a", "b"]);
        let m = ov(&[("scripts/**", &["a"])], &[("scripts/exit/**", &[])]);
        assert_eq!(
            m.select(&names(&["scripts/exit/s1.sh"]), &avail),
            Selection::Some(vec![])
        );
        assert_eq!(
            m.select(&names(&["scripts/x.sh"]), &avail),
            Selection::Some(names(&["a"]))
        );
    }

    #[test]
    fn an_override_list_replaces_a_broader_entry() {
        let avail = names(&["a", "b"]);
        let m = ov(&[("scripts/**", &["a"])], &[("scripts/exit/**", &["b"])]);
        assert_eq!(
            m.select(&names(&["scripts/exit/s1.sh"]), &avail),
            Selection::Some(names(&["b"]))
        );
    }

    #[test]
    fn a_plain_entry_more_specific_than_the_override_still_adds() {
        let avail = names(&["a", "b", "c"]);
        let m = ov(
            &[("scripts/**", &["a"]), ("scripts/exit/s1.sh", &["c"])],
            &[("scripts/exit/**", &["b"])],
        );
        assert_eq!(
            m.select(&names(&["scripts/exit/s1.sh"]), &avail),
            Selection::Some(names(&["b", "c"]))
        );
        assert_eq!(
            m.select(&names(&["scripts/exit/s2.sh"]), &avail),
            Selection::Some(names(&["b"]))
        );
    }

    #[test]
    fn overrides_of_equal_specificity_union() {
        let avail = names(&["a", "b"]);
        let m = ov(&[], &[("a/*.rs", &["a"]), ("a/?.rs", &["b"])]);
        assert_eq!(
            m.select(&names(&["a/x.rs"]), &avail),
            Selection::Some(names(&["a", "b"]))
        );
    }

    #[test]
    fn a_map_without_overrides_selects_as_the_union_did() {
        // Star's map, copied as a fixture.
        let m = ov(
            &[
                ("scripts/**", &["a", "b"]),
                ("scripts/exit/**", &[]),
                ("pipeline/**", &["a"]),
                ("docs/**", &[]),
            ],
            &[],
        );
        let avail = names(&["a", "b"]);
        for (path, want) in [
            ("scripts/exit/s1.sh", Selection::Some(names(&["a", "b"]))),
            ("scripts/x.sh", Selection::Some(names(&["a", "b"]))),
            ("pipeline/x.py", Selection::Some(names(&["a"]))),
            ("docs/x.md", Selection::Some(vec![])),
            ("new/x.txt", Selection::All),
        ] {
            assert_eq!(m.select(&names(&[path]), &avail), want, "{path}");
        }
    }

    #[test]
    fn an_unmapped_path_runs_everything() {
        let avail = names(&["unit", "contract", "e2e"]);
        assert_eq!(
            map().select(&names(&["src/a.rs", "build.gradle"]), &avail),
            Selection::All
        );
        assert_eq!(
            ImpactMap::default().select(&names(&["x"]), &avail),
            Selection::All
        );
        // Nothing changed, nothing to test.
        assert_eq!(map().select(&[], &avail), Selection::Some(vec![]));
    }

    #[test]
    fn bindings_say_when_a_level_runs() {
        let mut t = Testing::default();
        let mut a = Suite::new("a", "x", ParserKind::Tap);
        a.level = "fast".into();
        let mut b = Suite::new("b", "x", ParserKind::Tap);
        b.level = "e2e".into();
        t.suites = vec![a, b];
        // No bindings: everything in the test step only.
        assert_eq!(t.bound(When::TestStep).len(), 2);
        assert!(t.bound(When::Batch).is_empty());
        t.bindings = vec![
            Binding {
                level: "fast".into(),
                when: [When::Development, When::TestStep].into(),
            },
            Binding {
                level: "e2e".into(),
                when: [When::Batch].into(),
            },
        ];
        let n = |w| {
            t.bound(w)
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(n(When::Development), vec!["a"]);
        assert_eq!(n(When::TestStep), vec!["a"]);
        assert_eq!(n(When::Batch), vec!["b"]);
    }
}
