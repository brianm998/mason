// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules a definition must satisfy before it can be applied (Part 5):
//!
//! * every path reaches a terminal state (a landing step), and every loop has a bound;
//! * fan-out and joins behave;
//! * every referenced step, agent profile, resource and tool exists;
//! * nothing is used that this version cannot run.
//!
//! The rules are written so that a valid definition can never run forever or
//! strand a task: whatever the steps report, a walk through it ends in
//! `landed` or `failed` (the property tests check exactly that, through the
//! real reducer).

use crate::builtin::builtin_profile_names;
use crate::model::*;
use crate::tiers::{Tier, ABSTRACT_LEVELS};
use mason_adapter_api::contract::StepKind;
use mason_adapter_api::editcheck::{LANGUAGES, PLACEHOLDER};
use mason_core::State;
use mason_plugins::PluginType;
use std::collections::{BTreeMap, BTreeSet};

/// What this version of MASON can actually run.
#[derive(Clone, Debug)]
pub struct Capabilities {
    pub step_types: Vec<StepType>,
    pub fan_out: bool,
    pub conditions: bool,
    /// The step types plugins provide (Stage 19).
    pub plugins: Vec<PluginType>,
    /// The running provider's own effort levels. `None`: the provider is not
    /// known here, so a non-abstract effort cannot be judged.
    pub efforts: Option<Vec<String>>,
}

impl Capabilities {
    /// What the daemon can run now: agent, command, test, gate, approval and
    /// landing steps in a straight line with loops back. (`ci` and `pr` arrive
    /// in Stage 15, fan-out and conditions later still.)
    pub fn now() -> Capabilities {
        use StepType::*;
        Capabilities {
            step_types: vec![Agent, Command, Test, Gate, Approval, Landing],
            fan_out: false,
            conditions: false,
            plugins: vec![],
            efforts: None,
        }
    }

    /// The same, plus the step types these plugins provide.
    pub fn with_plugins(mut self, plugins: Vec<PluginType>) -> Capabilities {
        self.plugins = plugins;
        self
    }

    /// The same, knowing the running provider's own effort levels.
    pub fn with_efforts(mut self, efforts: Vec<String>) -> Capabilities {
        self.efforts = Some(efforts);
        self
    }

    /// The names of the plugin step types, for [`crate::parse_with`].
    pub fn plugin_names(&self) -> Vec<String> {
        self.plugins.iter().map(|p| p.name.clone()).collect()
    }

    pub fn plugin(&self, name: &str) -> Option<&PluginType> {
        self.plugins.iter().find(|p| p.name == name)
    }

    /// Everything the language can express, for checking a definition's shape
    /// independently of what can run yet.
    pub fn everything() -> Capabilities {
        Capabilities {
            step_types: StepType::ALL.to_vec(),
            fan_out: true,
            conditions: true,
            plugins: vec![],
            efforts: None,
        }
    }
}

/// Check an `effort` value: an abstract level, or one of the running provider's own.
fn check_effort(path: String, value: &str, caps: &Capabilities, p: &mut Vec<Problem>) {
    let Some(own) = &caps.efforts else { return };
    if ABSTRACT_LEVELS.contains(&value) || own.iter().any(|e| e == value) {
        return;
    }
    p.push(Problem::new(
        path,
        format!(
            "`{value}` is not an effort level; use {} (the running provider also accepts {}, which ties the pipeline to it)",
            ABSTRACT_LEVELS.join(", "),
            own.join(", ")
        ),
    ));
}

/// Things that are allowed but tie a pipeline to one provider: an explicit
/// model, or a provider-specific effort.
pub fn warnings(def: &Definition, caps: &Capabilities) -> Vec<Problem> {
    let mut w = vec![];
    let own = caps.efforts.clone().unwrap_or_default();
    let mut look = |base: String, model: &Option<String>, effort: &Option<String>| {
        if let Some(m) = model {
            w.push(Problem::new(
                format!("{base}.model"),
                format!("`{m}` is a real model name; it ties this pipeline to one provider (name a tier and let the provider's mapping choose)"),
            ));
        }
        if let Some(e) = effort {
            if !ABSTRACT_LEVELS.contains(&e.as_str()) && own.contains(e) {
                w.push(Problem::new(
                    format!("{base}.effort"),
                    format!("`{e}` is this provider's own effort; it ties this pipeline to it (use low, medium or high)"),
                ));
            }
        }
    };
    for (name, a) in &def.agents {
        look(format!("agent.{name}"), &a.model, &a.effort);
    }
    for s in def.steps.iter().filter(|s| s.kind == StepType::Agent) {
        look(format!("step.{}", s.name), &s.model, &s.effort);
    }
    unlisted_suites(def, &mut w);
    review_after_test(def, &mut w);
    dead_empty_impact_entries(def, &mut w);
    pytest_names(def, &mut w);
    never_without_smoke(def, &mut w);
    w
}

/// An agent review step that follows a test step, both sending reds back to develop: every
/// review red then runs the test step again.
fn review_after_test(def: &Definition, w: &mut Vec<Problem>) {
    use std::collections::BTreeSet;
    for r in def
        .steps
        .iter()
        .filter(|s| s.kind == StepType::Agent && s.category == State::Review)
    {
        if r.on_red.as_deref() != Some("develop") {
            continue;
        }
        // Does a test step that sends reds to develop lead to this review (transitively)?
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut todo: Vec<&str> = vec![r.name.as_str()];
        let mut found = false;
        while let Some(n) = todo.pop() {
            for s in &def.steps {
                if s.next.iter().any(|x| x == n) && seen.insert(s.name.as_str()) {
                    if s.category == State::Testing && s.on_red.as_deref() == Some("develop") {
                        found = true;
                    }
                    todo.push(s.name.as_str());
                }
            }
        }
        if found {
            w.push(Problem::new(
                format!("step.{}", r.name),
                "a review red re-runs the test step; put review before test",
            ));
        }
    }
}

/// A `whole_later` suite with `narrow_never` but no `narrow_smoke`: a `narrow_never` hit runs
/// the suite whole in the test step, since there are no smoke units to run beside the pick.
fn never_without_smoke(def: &Definition, w: &mut Vec<Problem>) {
    for s in &def.testing.suites {
        let Some(n) = &s.narrow else { continue };
        if s.whole_later.is_some() && !n.never.is_empty() && n.smoke.is_empty() {
            w.push(Problem::new(
                format!("suite.{}.narrow_smoke", s.name),
                "the suite has `whole_later` and `narrow_never` but no `narrow_smoke`: a changed `narrow_never` path runs it whole in the test step (narrowing is not trusted there); list smoke units to run only those and the pick instead",
            ));
        }
    }
}

/// A suite that narrows a `pytest` run by `{}` alone names its tests as dotted names, which
/// pytest takes for a missing file (#924).
fn pytest_names(def: &Definition, w: &mut Vec<Problem>) {
    for s in &def.testing.suites {
        let Some(n) = &s.narrow else { continue };
        if n.command.contains("pytest")
            && n.each.contains("{}")
            && !n.each.contains("{file}")
            && !n.each.contains("{path}")
        {
            w.push(Problem::new(
                format!("suite.{}.narrow_each", s.name),
                "pytest takes paths, not dotted names; use {file} (or {path})",
            ));
        }
    }
}

/// A plain `= []` impact entry that a broader non-empty entry always covers
/// changes nothing under the union.
fn dead_empty_impact_entries(def: &Definition, w: &mut Vec<Problem>) {
    use mason_testing::model::glob_specificity;
    let imp = &def.testing.impact;
    for (g, _) in imp.entries.iter().filter(|(_, s)| s.is_empty()) {
        // A path the empty entry names: wildcards become a literal.
        let sample: Vec<String> = g
            .trim_start_matches("./")
            .split('/')
            .map(|s| {
                if s == "**" || s.contains(['*', '?']) {
                    "x".into()
                } else {
                    s.to_string()
                }
            })
            .collect();
        let sample = sample.join("/");
        let covered = imp.entries.iter().any(|(h, hs)| {
            !hs.is_empty()
                && h != g
                && glob_specificity(h) < glob_specificity(g)
                && mason_testing::glob::matches(h, &sample)
        });
        if covered {
            w.push(Problem::new(
                format!("impact.{g}"),
                "has no effect under the union; did you mean `{ suites = [], override = true }`?",
            ));
        }
    }
}

/// Suites bound to `test_step` that no test step lists: the step then runs the
/// project file's single `test` command, and bindings, the impact map and the
/// rest of the suite machinery go unused. A warning only; what such a step
/// runs is unchanged.
fn unlisted_suites(def: &Definition, w: &mut Vec<Problem>) {
    let t = &def.testing;
    let mut levels: Vec<&str> = vec![];
    for b in t.bindings.iter().filter(|b| {
        b.when.contains(&mason_testing::When::TestStep)
            && t.suites.iter().any(|s| s.level == b.level)
    }) {
        if !levels.contains(&b.level.as_str()) {
            levels.push(&b.level);
        }
    }
    let tests: Vec<&Step> = def
        .steps
        .iter()
        .filter(|s| s.kind == StepType::Test)
        .collect();
    if levels.is_empty() || tests.is_empty() || tests.iter().any(|s| !s.suites.is_empty()) {
        return;
    }
    let names: Vec<String> = tests.iter().map(|s| format!("`{}`", s.name)).collect();
    let lv: Vec<String> = levels.iter().map(|l| format!("`{l}`")).collect();
    w.push(Problem::new(
        format!("step.{}.suites", tests[0].name),
        format!(
            "suites are bound to test_step (level {}) but test step {} lists none, so it runs only the project file's `test` command and the impact map, bindings and reruns go unused; list them with `suites = [...]` on the step, or remove the binding",
            lv.join(", "),
            names.join(", ")
        ),
    ));
}

/// Gates a test step may name.
pub const GATES: &[&str] = &[
    "negative_control",
    "assertion_scan",
    "acceptance",
    "repeat_new",
];

/// Suites, environments, bindings, the impact map and signatures all refer to
/// each other and to the definition's resources; every reference must exist.
fn validate_testing(def: &Definition, p: &mut Vec<Problem>) {
    let t = &def.testing;
    let suite_names: BTreeSet<&str> = t.suites.iter().map(|s| s.name.as_str()).collect();
    let levels: BTreeSet<&str> = t.suites.iter().map(|s| s.level.as_str()).collect();
    for s in &t.suites {
        let base = format!("suite.{}", s.name);
        if !s.env.is_empty() && t.environment(&s.env).is_none() {
            p.push(Problem::new(
                format!("{base}.env"),
                format!(
                    "there is no environment `{}`; define [environment.{}]",
                    s.env, s.env
                ),
            ));
        }
        if s.build.as_deref().is_some_and(|b| b.trim().is_empty()) {
            p.push(Problem::new(format!("{base}.build"), "must not be empty"));
        }
        for (i, n) in s.needs.iter().enumerate() {
            if !mason_testing::valid_need(n) {
                p.push(Problem::new(
                    format!("{base}.needs[{i}]"),
                    format!(
                        "`{n}` is not a need MASON knows: name a command a job finds on its PATH, like \"xcodegen\", or a variable that must be set, like \"env:ANDROID_HOME\""
                    ),
                ));
            }
        }
        for r in s.uses.keys() {
            if !def.resources.contains_key(r) {
                p.push(Problem::new(
                    format!("{base}.uses.{r}"),
                    format!("there is no resource `{r}`; declare it as [resource.{r}]"),
                ));
            }
        }
        if let Some(r) = &s.rerun {
            if !r.contains("{tests}") {
                p.push(Problem::new(
                    format!("{base}.rerun"),
                    "must contain `{tests}`, where the failing test names go",
                ));
            }
        }
        if let Some(r) = &s.skip {
            if !r.contains("{tests}") && !r.contains("{skips}") {
                p.push(Problem::new(
                    format!("{base}.skip"),
                    "must contain `{tests}` or `{skips}`, where the known-red test names go",
                ));
            }
        }
        for (key, v) in [("dev_command", &s.dev_command), ("dev_build", &s.dev_build)] {
            if v.as_ref()
                .is_some_and(|c| !c.contains("{packages}") && !c.contains("{tests_for_change}"))
            {
                p.push(Problem::new(
                    format!("{base}.{key}"),
                    "must contain `{packages}`, where the `-p` list of the touched packages goes (or `{tests_for_change}`, where the affected test targets go)",
                ));
            }
        }
        if s.dev_build.is_some() && s.dev_command.is_none() {
            p.push(Problem::new(
                format!("{base}.dev_build"),
                "needs dev_command: it is the build of that command",
            ));
        }
        if s.parser == mason_testing::ParserKind::Regex
            && s.pass_regex.is_none()
            && s.fail_regex.is_none()
        {
            p.push(Problem::new(
                format!("{base}.parser"),
                "the regex parser needs pass_regex or fail_regex",
            ));
        }
        for (k, v) in [
            ("pass_regex", &s.pass_regex),
            ("fail_regex", &s.fail_regex),
            ("credit_regex", &s.credit_regex),
        ] {
            if let Some(Err(e)) = v.as_deref().map(mason_testing::parse::check_regex) {
                p.push(Problem::new(format!("{base}.{k}"), e));
            }
        }
        if s.parser == mason_testing::ParserKind::Regex
            && s.min_tests >= 1
            && s.pass_regex
                .as_deref()
                .is_some_and(mason_testing::parse::matches_blank_line)
        {
            p.push(Problem::new(
                format!("{base}.pass_regex"),
                "pass_regex matches a blank line; it must match a result line",
            ));
        }
    }
    for e in &t.environments {
        for r in e.uses.keys() {
            if !def.resources.contains_key(r) {
                p.push(Problem::new(
                    format!("environment.{}.uses.{r}", e.name),
                    format!("there is no resource `{r}`; declare it as [resource.{r}]"),
                ));
            }
        }
        if e.kind == mason_testing::EnvKind::Compose && e.file.is_none() {
            p.push(Problem::new(
                format!("environment.{}.file", e.name),
                "a compose environment needs its compose file",
            ));
        }
    }
    for b in &t.bindings {
        if !levels.contains(b.level.as_str()) {
            p.push(Problem::new(
                format!("binding.{}", b.level),
                format!("no suite has level `{}`", b.level),
            ));
        }
    }
    for (glob, suites) in t.impact.entries.iter().chain(&t.impact.overrides) {
        for s in suites {
            if !suite_names.contains(s.as_str()) {
                p.push(Problem::new(
                    format!("impact.{glob}"),
                    format!("there is no suite `{s}`"),
                ));
            }
        }
    }
    for g in &t.signatures {
        if let Err(e) = mason_testing::parse::check_regex(&g.pattern) {
            p.push(Problem::new(format!("signature.{}.pattern", g.name), e));
        }
    }
    for s in &def.steps {
        let base = format!("step.{}", s.name);
        for (i, name) in s.suites.iter().enumerate() {
            if !suite_names.contains(name.as_str()) {
                p.push(Problem::new(
                    format!("{base}.suites[{i}]"),
                    format!("there is no suite `{name}`; define [suite.{name}]"),
                ));
            }
        }
        for (i, g) in s.gates.iter().enumerate() {
            if !GATES.contains(&g.as_str()) {
                p.push(Problem::new(
                    format!("{base}.gates[{i}]"),
                    format!("unknown gate `{g}`; the gates are {}", GATES.join(", ")),
                ));
            }
        }
        if !s.suites.is_empty() && s.command.is_some() {
            p.push(Problem::new(
                format!("{base}.command"),
                "a step runs either its suites or one command, not both",
            ));
        }
        if !s.suites.is_empty() && s.build.is_some() {
            p.push(Problem::new(
                format!("{base}.build"),
                "`build` goes with the step's one command; suites build in their own commands",
            ));
        }
        if s.build.as_deref().is_some_and(|b| b.trim().is_empty()) {
            p.push(Problem::new(format!("{base}.build"), "must not be empty"));
        }
        if !s.gates.is_empty() && s.suites.is_empty() {
            p.push(Problem::new(
                format!("{base}.gates"),
                "gates judge suites; this step names none",
            ));
        }
        if s.repeat_new.is_some() && !s.gates.iter().any(|g| g == "repeat_new") {
            p.push(Problem::new(
                format!("{base}.repeat_new"),
                "sets the mode of the `repeat_new` gate, which `gates` does not name",
            ));
        }
    }
}

/// The contract tools for a category's agent steps.
pub fn contract_kind(c: State) -> Option<StepKind> {
    match c {
        State::Exploring => Some(StepKind::Explore),
        State::Developing => Some(StepKind::Develop),
        State::Review => Some(StepKind::Review),
        _ => None,
    }
}

/// Which optional keys each step type accepts, beyond the ones every step has
/// (`type`, `category`, `next`, `on_red`, `max_rounds`, `uses`, `when`, `join`).
fn type_keys(k: StepType) -> &'static [&'static str] {
    match k {
        StepType::Agent => &[
            "agent",
            "model",
            "effort",
            "budget",
            "tools",
            "read_only",
            "submit_gate",
            "submit_gate_reds",
            "submit_gate_suites",
        ],
        StepType::Command => &["command", "budget"],
        StepType::Test => &[
            "command",
            "build",
            "suites",
            "budget",
            "gates",
            "repeat_new",
        ],
        StepType::Gate => &["command", "suites", "budget"],
        StepType::Approval => &[],
        StepType::Ci => &["suites", "budget", "policy"],
        StepType::Pr => &["budget", "policy"],
        StepType::Landing => &["policy", "budget"],
        // Settings are checked against the plugin's schema instead.
        StepType::Plugin => &["budget"],
    }
}

fn set_keys(s: &Step) -> Vec<&'static str> {
    let mut v = vec![];
    if s.agent.is_some() {
        v.push("agent");
    }
    if s.model.is_some() {
        v.push("model");
    }
    if s.effort.is_some() {
        v.push("effort");
    }
    if s.budget.is_some() {
        v.push("budget");
    }
    if s.tools.is_some() {
        v.push("tools");
    }
    if s.read_only.is_some() {
        v.push("read_only");
    }
    if s.command.is_some() {
        v.push("command");
    }
    if s.build.is_some() {
        v.push("build");
    }
    if !s.suites.is_empty() {
        v.push("suites");
    }
    if s.policy.is_some() {
        v.push("policy");
    }
    if !s.gates.is_empty() {
        v.push("gates");
    }
    if s.repeat_new.is_some() {
        v.push("repeat_new");
    }
    if s.submit_gate.is_some() {
        v.push("submit_gate");
    }
    if s.submit_gate_reds.is_some() {
        v.push("submit_gate_reds");
    }
    if !s.submit_gate_suites.is_empty() {
        v.push("submit_gate_suites");
    }
    v
}

fn stage_for(k: StepType) -> &'static str {
    match k {
        StepType::Gate => "Stage 9",
        StepType::Ci | StepType::Pr => "Stage 15",
        _ => "a later stage",
    }
}

/// `[ci.agent_runs]` (task 4303): each entry is a workflow file name, never a path or a ref,
/// that MASON can put in the dispatch address. The list is read from the base branch's
/// definition only; no override or overlay key can name it.
fn agent_runs_rules(def: &Definition, p: &mut Vec<Problem>) {
    for (file, run) in &def.agent_runs {
        let at = format!("ci.agent_runs.{file}");
        let plain = file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !plain || file.starts_with('.') || !(file.ends_with(".yml") || file.ends_with(".yaml")) {
            p.push(Problem::new(
                &at,
                "name a workflow file in .github/workflows/, like `release.yml`",
            ));
        }
        if run.max_per_task == 0 {
            p.push(Problem::new(
                format!("{at}.max_per_task"),
                "1 or more; remove the entry to allow none",
            ));
        }
    }
}

pub fn validate(def: &Definition, caps: &Capabilities) -> Vec<Problem> {
    let mut p: Vec<Problem> = vec![];
    if def.schema != 1 {
        p.push(Problem::new(
            "schema",
            format!(
                "schema {} is not supported; this version reads schema 1",
                def.schema
            ),
        ));
    }

    // Entry points.
    if def.step(&def.start).is_none() {
        p.push(Problem::new(
            "start",
            format!("`{}` is not a step", def.start),
        ));
    }
    if let Some(e) = &def.explored_entry {
        match def.step(e) {
            None => p.push(Problem::new("explored_entry", format!("`{e}` is not a step"))),
            Some(s) if s.category == State::Exploring => p.push(Problem::new(
                "explored_entry",
                format!("`{e}` is an exploring step; this is where tasks that skip exploring start, so it must come after exploring"),
            )),
            Some(_) => {}
        }
    }
    if def.steps.is_empty() {
        p.push(Problem::new("step", "a definition needs at least one step"));
    }

    for (name, a) in &def.agents {
        if let Some(t) = &a.tier {
            if Tier::parse(t).is_none() {
                p.push(Problem::new(
                    format!("agent.{name}.tier"),
                    format!(
                        "`{t}` is not a tier; use deep or light (fast is another name for light)"
                    ),
                ));
            }
        }
        if let Some(e) = &a.effort {
            check_effort(format!("agent.{name}.effort"), e, caps, &mut p);
        }
    }

    validate_testing(def, &mut p);
    agent_runs_rules(def, &mut p);

    let names: BTreeSet<&str> = def.steps.iter().map(|s| s.name.as_str()).collect();
    let max_rounds_ok = |s: &Step| s.max_rounds.is_some();

    for s in &def.steps {
        let base = format!("step.{}", s.name);

        let plugin = match s.kind {
            StepType::Plugin => {
                let name = s.plugin.as_deref().unwrap_or_default();
                match caps.plugin(name) {
                    Some(pt) => Some(pt),
                    None => {
                        p.push(Problem::new(
                            format!("{base}.type"),
                            format!(
                                "no extension provides the step type `{name}`; it must be in .mason/extensions/ on the base branch, and valid"
                            ),
                        ));
                        continue;
                    }
                }
            }
            _ => None,
        };
        if let Some(pt) = plugin {
            if !pt
                .categories
                .iter()
                .any(|c| *c == category_name(s.category))
            {
                p.push(Problem::new(
                    format!("{base}.category"),
                    format!(
                        "a {} step cannot be in `{}`; use {}",
                        pt.name,
                        category_name(s.category),
                        pt.categories.join(" or ")
                    ),
                ));
            }
            let settings = serde_json::Value::Object(s.config.clone().into_iter().collect());
            for m in mason_plugins::schema::validate(&pt.config_schema, &settings) {
                p.push(Problem::new(
                    format!("{base}.settings"),
                    format!("{m} (the {} plugin's settings)", pt.name),
                ));
            }
        } else if !s.kind.categories().contains(&s.category) {
            let allowed: Vec<&str> = s
                .kind
                .categories()
                .iter()
                .map(|c| category_name(*c))
                .collect();
            p.push(Problem::new(
                format!("{base}.category"),
                format!(
                    "a {} step cannot be in `{}`; use {}",
                    s.type_name(),
                    category_name(s.category),
                    allowed.join(" or ")
                ),
            ));
        }
        if s.kind != StepType::Plugin && !caps.step_types.contains(&s.kind) {
            p.push(Problem::new(
                format!("{base}.type"),
                format!(
                    "step type `{}` cannot run yet (it arrives in {})",
                    s.type_name(),
                    stage_for(s.kind)
                ),
            ));
        }
        for k in set_keys(s) {
            if !type_keys(s.kind).contains(&k) {
                p.push(Problem::new(
                    format!("{base}.{k}"),
                    format!("`{k}` does not apply to {} steps", s.type_name()),
                ));
            }
        }

        // Agent steps: profile and tools.
        if s.kind == StepType::Agent {
            if let Some(a) = &s.agent {
                if !def.agents.contains_key(a) && !builtin_profile_names().contains(&a.as_str()) {
                    p.push(Problem::new(
                        format!("{base}.agent"),
                        format!(
                            "there is no agent profile `{a}`; define [agent.{a}] or use one of {}",
                            builtin_profile_names().join(", ")
                        ),
                    ));
                }
            }
            if let Some(e) = &s.effort {
                check_effort(format!("{base}.effort"), e, caps, &mut p);
            }
            if let Some(kind) = contract_kind(s.category) {
                if let Some(tools) = &s.tools {
                    for (i, t) in tools.iter().enumerate() {
                        if !kind.tools().contains(&t.as_str()) {
                            p.push(Problem::new(
                                format!("{base}.tools[{i}]"),
                                format!(
                                    "`{t}` is not available in a {} step; available: {}",
                                    category_name(s.category),
                                    kind.tools().join(", ")
                                ),
                            ));
                        }
                    }
                    if !tools
                        .iter()
                        .any(|t| kind.terminal_tools().contains(&t.as_str()))
                    {
                        p.push(Problem::new(
                            format!("{base}.tools"),
                            format!(
                                "the step could never finish: it needs {}",
                                kind.terminal_tools().join(" or ")
                            ),
                        ));
                    }
                }
                if s.read_only == Some(false) && kind.read_only() {
                    p.push(Problem::new(
                        format!("{base}.read_only"),
                        format!("{} steps are always read-only", category_name(s.category)),
                    ));
                }
            }
        }
        if s.kind == StepType::Command && s.command.as_deref().is_none_or(|c| c.trim().is_empty()) {
            p.push(Problem::new(
                format!("{base}.command"),
                "a command step needs a `command`",
            ));
        }

        // Loops.
        match (&s.on_red, s.max_rounds) {
            (Some(r), mr) => {
                if !matches!(s.category, State::Testing | State::Review | State::Landing) {
                    p.push(Problem::new(format!("{base}.on_red"), format!("only testing, review and landing steps can be sent back; this one is `{}`", category_name(s.category))));
                }
                match def.step(r) {
                    None => p.push(Problem::new(
                        format!("{base}.on_red"),
                        format!("`{r}` is not a step"),
                    )),
                    Some(t) if t.category != State::Developing => p.push(Problem::new(
                        format!("{base}.on_red"),
                        format!(
                            "`{r}` is a {} step; red work goes back to a developing step",
                            category_name(t.category)
                        ),
                    )),
                    Some(_) => {}
                }
                if mr.is_none() {
                    p.push(Problem::new(format!("{base}.max_rounds"), "this step loops back with on_red, so it needs max_rounds to bound the loop"));
                }
            }
            (None, Some(_)) => p.push(Problem::new(
                format!("{base}.max_rounds"),
                "max_rounds is only meaningful with on_red",
            )),
            (None, None) => {}
        }

        // Where it goes next.
        let mut seen = BTreeSet::new();
        for (i, n) in s.next.iter().enumerate() {
            let path = format!(
                "{base}.next{}",
                if s.next.len() > 1 {
                    format!("[{i}]")
                } else {
                    String::new()
                }
            );
            if !seen.insert(n.as_str()) {
                p.push(Problem::new(&path, format!("`{n}` is listed twice")));
            }
            match def.step(n) {
                None => p.push(Problem::new(&path, format!("`{n}` is not a step"))),
                Some(t) => {
                    if t.name == s.name {
                        p.push(Problem::new(
                            &path,
                            "a step cannot be its own next step; loop back with on_red",
                        ));
                    } else if category_order(t.category) < category_order(s.category) {
                        p.push(Problem::new(
                            &path,
                            format!("`{n}` is a {} step, which is before this {} step; going back is what on_red is for", category_name(t.category), category_name(s.category)),
                        ));
                    }
                }
            }
        }
        if s.next.len() > 1 && !caps.fan_out {
            p.push(Problem::new(
                format!("{base}.next"),
                "fan-out cannot run yet: a step can have only one next step",
            ));
        }
        if s.next.is_empty() && s.kind != StepType::Landing {
            p.push(Problem::new(format!("{base}.next"), format!("this {} step ends the path but is not a landing step, so tasks would be stranded here; give it a `next`", s.type_name())));
        }
        if !s.next.is_empty() && s.kind == StepType::Landing {
            p.push(Problem::new(
                format!("{base}.next"),
                "nothing can follow a landing step yet: landing ends the task",
            ));
        }

        for r in s.uses.keys() {
            if !def.resources.contains_key(r) {
                p.push(Problem::new(
                    format!("{base}.uses.{r}"),
                    format!("there is no resource `{r}`; declare it as [resource.{r}]"),
                ));
            }
        }
        if let Some(w) = &s.when {
            if !caps.conditions {
                p.push(Problem::new(
                    format!("{base}.when"),
                    "conditions cannot run yet",
                ));
            } else if !(w.starts_with("plan.") || w.starts_with("task.")) || w.len() < 6 {
                p.push(Problem::new(
                    format!("{base}.when"),
                    format!("`{w}` is not a condition; use plan.<name> or task.<name>"),
                ));
            }
        }
    }

    edit_check_rules(def, &mut p);

    // Graph-wide rules need every reference to be sound first.
    let refs_sound = !p.iter().any(|x| x.message.contains("is not a step"));
    if refs_sound && !def.steps.is_empty() && def.step(&def.start).is_some() {
        graph_rules(def, caps, &names, &mut p, max_rounds_ok);
    }
    p
}

/// `[edit_check.<language>]` (s1427): a check that could never run, or whose errors
/// nobody can read, is a mistake rather than silently off.
fn edit_check_rules(def: &Definition, p: &mut Vec<Problem>) {
    for c in &def.edit_check {
        let base = format!("edit_check.{}", c.language);
        if !LANGUAGES.contains(&c.language.as_str()) {
            p.push(Problem::new(
                &base,
                format!(
                    "unknown language `{}`; the languages are {}",
                    c.language,
                    LANGUAGES.join(", ")
                ),
            ));
        }
        if c.globs.is_empty() || c.globs.iter().any(|g| g.trim().is_empty()) {
            p.push(Problem::new(
                format!("{base}.globs"),
                "needs at least one path pattern, none of them empty",
            ));
        }
        if c.command
            .first()
            .is_none_or(|program| program.trim().is_empty())
        {
            p.push(Problem::new(
                format!("{base}.command"),
                "needs the program to run and its arguments",
            ));
        } else if !c.command.iter().skip(1).any(|a| a.contains(PLACEHOLDER)) {
            p.push(Problem::new(
                format!("{base}.command"),
                format!("an argument must hold `{PLACEHOLDER}`, where the file to check goes"),
            ));
        }
    }
}

fn graph_rules(
    def: &Definition,
    _caps: &Capabilities,
    _names: &BTreeSet<&str>,
    p: &mut Vec<Problem>,
    _mr: impl Fn(&Step) -> bool,
) {
    // Reachability from the entry points, along next and on_red.
    let mut reached: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = vec![def.start.clone()];
    if let Some(e) = &def.explored_entry {
        if def.step(e).is_some() {
            stack.push(e.clone());
        }
    }
    while let Some(n) = stack.pop() {
        if !reached.insert(n.clone()) {
            continue;
        }
        if let Some(s) = def.step(&n) {
            stack.extend(s.next.iter().cloned());
            stack.extend(s.on_red.iter().cloned());
        }
    }
    for s in &def.steps {
        if !reached.contains(&s.name) {
            p.push(Problem::new(
                format!("step.{}", s.name),
                "not reachable from `start` or `explored_entry`; remove it or connect it",
            ));
        }
    }

    // `next` must be acyclic: every loop goes through on_red, which is bounded.
    let mut state: BTreeMap<&str, u8> = BTreeMap::new(); // 1 visiting, 2 done
    fn dfs<'a>(
        def: &'a Definition,
        n: &'a str,
        state: &mut BTreeMap<&'a str, u8>,
        p: &mut Vec<Problem>,
    ) {
        state.insert(n, 1);
        if let Some(s) = def.step(n) {
            for m in &s.next {
                match state.get(m.as_str()) {
                    Some(1) => p.push(Problem::new(format!("step.{n}.next"), format!("`{n}` leads back to `{m}`, an unbounded loop; loops must use on_red with max_rounds"))),
                    Some(_) => {}
                    None => dfs(def, m, state, p),
                }
            }
        }
        state.insert(n, 2);
    }
    for s in &def.steps {
        if !state.contains_key(s.name.as_str()) {
            dfs(def, &s.name, &mut state, p);
        }
    }

    fan_out_rules(def, p);
}

/// Forward closure from `from` along `next`, not expanding past join steps.
/// Returns (steps inside, join steps reached).
fn closure(def: &Definition, from: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut inside = BTreeSet::new();
    let mut joins = BTreeSet::new();
    let mut stack = vec![from.to_string()];
    while let Some(n) = stack.pop() {
        let Some(s) = def.step(&n) else { continue };
        if s.join.is_some() {
            joins.insert(n);
            continue;
        }
        if inside.insert(n) {
            stack.extend(s.next.iter().cloned());
        }
    }
    (inside, joins)
}

fn fan_out_rules(def: &Definition, p: &mut Vec<Problem>) {
    let mut preds: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for s in &def.steps {
        for n in &s.next {
            preds.entry(n.as_str()).or_default().insert(s.name.as_str());
        }
    }
    let mut joins_used: BTreeSet<String> = BTreeSet::new();
    for f in def.steps.iter().filter(|s| s.next.len() >= 2) {
        let base = format!("step.{}.next", f.name);
        let mut branch_sets = vec![];
        let mut ok = true;
        for b in &f.next {
            let (inside, joins) = closure(def, b);
            if joins.len() != 1 {
                p.push(Problem::new(&base, format!("the branch starting at `{b}` must reach exactly one join step (a step with `join`), but reaches {}", joins.len())));
                ok = false;
            }
            for n in &inside {
                let s = def.step(n).expect("exists");
                if s.next.len() >= 2 {
                    p.push(Problem::new(
                        &base,
                        format!(
                            "`{n}` fans out again inside a branch; nested fan-out is not supported"
                        ),
                    ));
                    ok = false;
                }
                if s.kind == StepType::Landing {
                    p.push(Problem::new(&base, format!("the branch starting at `{b}` reaches the landing step `{n}` before it rejoins")));
                    ok = false;
                }
            }
            branch_sets.push((inside, joins));
        }
        if !ok {
            continue;
        }
        let join_names: BTreeSet<&String> =
            branch_sets.iter().flat_map(|(_, j)| j.iter()).collect();
        if join_names.len() != 1 {
            p.push(Problem::new(
                &base,
                "the branches end at different join steps; they must all meet at one",
            ));
            continue;
        }
        let j = (*join_names.iter().next().expect("one")).clone();
        joins_used.insert(j.clone());
        let mut all: BTreeSet<&str> = BTreeSet::new();
        for (i, (inside, _)) in branch_sets.iter().enumerate() {
            for n in inside {
                if !all.insert(n.as_str()) {
                    p.push(Problem::new(&base, format!("branches overlap at `{n}` (branch {i}); each step may belong to only one branch")));
                }
            }
        }
        // Nothing may enter a branch from outside, and only the branches may enter the join.
        for n in &all {
            for pr in preds.get(n).into_iter().flatten() {
                if *pr != f.name && !all.contains(pr) {
                    p.push(Problem::new(
                        format!("step.{n}"),
                        format!(
                            "`{n}` is inside the fan-out at `{}` but is also reached from `{pr}`",
                            f.name
                        ),
                    ));
                }
            }
        }
        for pr in preds.get(j.as_str()).into_iter().flatten() {
            if !all.contains(pr) {
                p.push(Problem::new(format!("step.{j}"), format!("the join `{j}` is also reached from `{pr}`, which is outside the fan-out at `{}`", f.name)));
            }
        }
    }
    for s in def.steps.iter().filter(|s| s.join.is_some()) {
        if !joins_used.contains(&s.name)
            && !p
                .iter()
                .any(|x| x.message.contains(&format!("`{}`", s.name)))
        {
            p.push(Problem::new(
                format!("step.{}.join", s.name),
                "this step is marked as a join but no fan-out leads to it",
            ));
        }
    }
}

#[cfg(test)]
mod edit_check_tests {
    use super::*;

    const BASE: &str =
        "schema = 1\nstart = \"s\"\n[step.s]\ntype = \"landing\"\ncategory = \"landing\"\n";

    fn problems(table: &str) -> Vec<Problem> {
        let def = crate::parse::parse(&format!("{BASE}{table}")).expect("it parses");
        validate(&def, &Capabilities::now())
            .into_iter()
            .filter(|p| p.path.starts_with("edit_check"))
            .collect()
    }

    #[test]
    fn a_valid_block_parses_and_passes() {
        let table = "[edit_check.rust]\nglobs = [\"**/*.rs\"]\ncommand = [\"rustfmt\", \"--check\", \"{file}\"]\n\
                     [edit_check.swift]\nglobs = [\"**/*.swift\"]\ncommand = [\"swiftc\", \"-parse\", \"{file}\"]\n";
        assert_eq!(problems(table), []);
        let def = crate::parse::parse(&format!("{BASE}{table}")).unwrap();
        let names: Vec<&str> = def.edit_check.iter().map(|c| c.language.as_str()).collect();
        assert_eq!(names, ["rust", "swift"]);
        assert_eq!(def.edit_check[1].command, ["swiftc", "-parse", "{file}"]);
    }

    #[test]
    fn each_mistake_is_rejected_with_a_message() {
        let table = |lang: &str, globs: &str, command: &str| {
            format!("[edit_check.{lang}]\nglobs = {globs}\ncommand = {command}\n")
        };
        let ok_globs = "[\"**/*.rs\"]";
        let ok_command = "[\"rustfmt\", \"{file}\"]";
        for (text, path, says) in [
            (
                table("rust", "[]", ok_command),
                "edit_check.rust.globs",
                "at least one",
            ),
            (
                table("rust", "[\"\"]", ok_command),
                "edit_check.rust.globs",
                "empty",
            ),
            (
                table("rust", ok_globs, "[]"),
                "edit_check.rust.command",
                "program",
            ),
            (
                table("rust", ok_globs, "[\"\", \"{file}\"]"),
                "edit_check.rust.command",
                "program",
            ),
            (
                table("rust", ok_globs, "[\"rustfmt\"]"),
                "edit_check.rust.command",
                "{file}",
            ),
            (
                table("rust", ok_globs, "[\"{file}\"]"),
                "edit_check.rust.command",
                "{file}",
            ),
            (
                table("kotlin", ok_globs, ok_command),
                "edit_check.kotlin",
                "unknown language",
            ),
        ] {
            let found = problems(&text);
            assert!(
                found
                    .iter()
                    .any(|p| p.path == path && p.message.contains(says)),
                "{text}: {found:?}"
            );
        }
        let missing = problems("[edit_check.rust]\n");
        assert_eq!(missing.len(), 2, "{missing:?}");
        for bad in [
            "[edit_check.rust]\nglob = []\n",
            "[edit_check]\nrust = 1\n",
            "[edit_check.rust]\ncommand = \"rustfmt {file}\"\n",
        ] {
            assert!(
                crate::parse::parse(&format!("{BASE}{bad}")).is_err(),
                "{bad}"
            );
        }
    }
}
