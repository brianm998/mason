// SPDX-License-Identifier: GPL-3.0-or-later

//! The pure part of the `script` release provider (task 1688, decision 1676): the step
//! markers a release script prints, and the table that maps its exit codes to outcomes.
//! No I/O; `mason_adapters::release_script` runs the script.

use crate::release_provider::{RunEnd, RunEvidence};

/// The eight steps of a build run, in order (`docs/releases.md`). A marker naming
/// anything else goes to the log only.
pub const STEP_NAMES: [&str; 8] = [
    "releasable",
    "gate",
    "version",
    "bump",
    "push",
    "build",
    "destinations",
    "draft",
];

/// The step a marker says happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerState {
    Start,
    Done,
    Fail,
    Skip,
}

impl MarkerState {
    pub fn as_str(self) -> &'static str {
        match self {
            MarkerState::Start => "start",
            MarkerState::Done => "done",
            MarkerState::Fail => "fail",
            MarkerState::Skip => "skip",
        }
    }
    pub fn parse(s: &str) -> Option<MarkerState> {
        Some(match s {
            "start" => MarkerState::Start,
            "done" => MarkerState::Done,
            "fail" => MarkerState::Fail,
            "skip" => MarkerState::Skip,
            _ => return None,
        })
    }
}

/// One `::release-step` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepEvent {
    pub name: String,
    pub state: MarkerState,
    pub fields: Vec<(String, String)>,
}

/// `::release-step <name> start|done|fail|skip [k=v …]` at the start of a line. Anything
/// else (other output, an unknown step or state, a field without `=`) is not a step.
pub fn parse_marker(line: &str) -> Option<StepEvent> {
    let rest = line.trim_end().strip_prefix("::release-step ")?;
    let mut it = rest.split_whitespace();
    let name = it.next()?;
    if !STEP_NAMES.contains(&name) {
        return None;
    }
    let state = MarkerState::parse(it.next()?)?;
    let mut fields = Vec::new();
    for tok in it {
        let (k, v) = tok.split_once('=')?;
        if k.is_empty() {
            return None;
        }
        fields.push((k.to_string(), v.to_string()));
    }
    Some(StepEvent {
        name: name.to_string(),
        state,
        fields,
    })
}

/// What an exit code of the script means, as the train's table says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptOutcome {
    Done,
    FailedBeforeUpload,
    FailedAfterUpload,
    Unconfirmed,
}

impl ScriptOutcome {
    pub fn parse(s: &str) -> Option<ScriptOutcome> {
        Some(match s {
            "done" => ScriptOutcome::Done,
            "failed-before-upload" => ScriptOutcome::FailedBeforeUpload,
            "failed-after-upload" => ScriptOutcome::FailedAfterUpload,
            "unconfirmed" => ScriptOutcome::Unconfirmed,
            _ => return None,
        })
    }
}

/// The train's exit table: code to outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExitTable(pub Vec<(i32, ScriptOutcome)>);

impl ExitTable {
    pub fn get(&self, code: i32) -> Option<ScriptOutcome> {
        self.0.iter().find(|(c, _)| *c == code).map(|(_, o)| *o)
    }
}

/// What a finished script shows. A code the table does not list, or no code at all (a
/// death by signal), is `Unseen` and so `unconfirmed`: guessing `failed-before-upload`
/// would delete a draft that may already have been uploaded. `upload_started` is what
/// the markers showed; the table's `failed-after-upload` sets it regardless.
pub fn evidence_for(code: Option<i32>, table: &ExitTable, upload_started: bool) -> RunEvidence {
    let ev = |run, up, draft| RunEvidence {
        run,
        upload_started: up,
        destinations: Vec::new(),
        draft_complete: draft,
    };
    match code.and_then(|c| table.get(c)) {
        Some(ScriptOutcome::Done) => ev(RunEnd::Succeeded, upload_started, true),
        Some(ScriptOutcome::FailedBeforeUpload) => ev(RunEnd::Failed, false, false),
        Some(ScriptOutcome::FailedAfterUpload) => ev(RunEnd::Failed, true, false),
        Some(ScriptOutcome::Unconfirmed) | None => ev(RunEnd::Unseen, upload_started, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release_provider::{classify, Outcome};

    #[test]
    fn markers() {
        let e = parse_marker("::release-step build start").unwrap();
        assert_eq!((e.name.as_str(), e.state), ("build", MarkerState::Start));
        let e = parse_marker("::release-step draft fail url=http://x a=b\n").unwrap();
        assert_eq!(e.state, MarkerState::Fail);
        assert_eq!(
            e.fields,
            vec![("url".into(), "http://x".into()), ("a".into(), "b".into())]
        );
        assert!(parse_marker("::release-step gate skip").is_some());
        for bad in [
            "",
            "building...",
            " ::release-step gate done",
            "::release-step gate",
            "::release-step gate finished",
            "::release-step nosuch done",
            "::release-step gate done novalue",
            "::release-step gate done =v",
            "::release-stepgate done",
        ] {
            assert!(parse_marker(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn table_maps_codes() {
        use ScriptOutcome as S;
        let t = ExitTable(vec![
            (0, S::Done),
            (1, S::FailedBeforeUpload),
            (5, S::FailedAfterUpload),
            (6, S::Unconfirmed),
        ]);
        let cls = |c, up| classify(&evidence_for(c, &t, up));
        assert_eq!(cls(Some(0), true), Some(Outcome::Ready));
        assert_eq!(cls(Some(1), false), Some(Outcome::FailedBeforeUpload));
        assert_eq!(cls(Some(1), true), Some(Outcome::FailedBeforeUpload));
        assert_eq!(cls(Some(5), false), Some(Outcome::FailedAfterUpload));
        assert_eq!(cls(Some(6), false), Some(Outcome::Unconfirmed));
        assert_eq!(cls(Some(7), false), Some(Outcome::Unconfirmed));
        assert_eq!(cls(None, true), Some(Outcome::Unconfirmed));
        assert_eq!(cls(None, false), Some(Outcome::Unconfirmed));
    }

    #[test]
    fn outcome_names() {
        assert_eq!(ScriptOutcome::parse("done"), Some(ScriptOutcome::Done));
        assert!(ScriptOutcome::parse("ready").is_none());
    }
}
