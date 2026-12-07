// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(dead_code)]

//! A scripted release provider for tests (task 1687). It lives here, not in `crates/testing`.

use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::{ApiError, ErrorKind};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug)]
pub enum Scenario {
    Ready,
    FailedBeforeUpload,
    FailedAfterUpload,
    Unconfirmed,
    Cancelled,
    Running,
}

#[derive(Default)]
struct State {
    tag: String,
    sha: String,
    run: Option<String>,
    runs_started: u32,
    evidence: Option<RunEvidence>,
    visibility: Option<Visibility>,
    deleted: Vec<String>,
}

pub struct FakeRelease {
    s: Mutex<State>,
}

fn invalid(m: &str) -> ApiError {
    ApiError::new(ErrorKind::Invalid, m)
}

fn dest(name: &str, state: DestinationState) -> Destination {
    Destination {
        name: name.into(),
        state,
    }
}

impl FakeRelease {
    pub fn new() -> FakeRelease {
        FakeRelease {
            s: Mutex::new(State::default()),
        }
    }

    /// What the next `outcome` reports, and the draft that goes with it.
    pub fn script(&self, sc: Scenario) {
        use DestinationState as D;
        let (run, up, ds, draft, vis) = match sc {
            Scenario::Ready => (
                RunEnd::Succeeded,
                true,
                vec![
                    dest("testflight", D::Confirmed),
                    dest("firebase", D::Confirmed),
                ],
                true,
                Some(Visibility::Draft),
            ),
            Scenario::FailedBeforeUpload => (
                RunEnd::Failed,
                false,
                vec![dest("testflight", D::NotAttempted)],
                false,
                Some(Visibility::Draft),
            ),
            Scenario::FailedAfterUpload => (
                RunEnd::Failed,
                true,
                vec![dest("testflight", D::Failed)],
                false,
                Some(Visibility::Draft),
            ),
            Scenario::Unconfirmed => (
                RunEnd::Succeeded,
                true,
                vec![dest("testflight", D::Unconfirmed)],
                true,
                Some(Visibility::Draft),
            ),
            Scenario::Cancelled => (
                RunEnd::Cancelled,
                false,
                vec![],
                false,
                Some(Visibility::Draft),
            ),
            Scenario::Running => (
                RunEnd::Running,
                false,
                vec![],
                false,
                Some(Visibility::Draft),
            ),
        };
        let mut s = self.s.lock().unwrap();
        s.evidence = Some(RunEvidence {
            run,
            upload_started: up,
            destinations: ds,
            draft_complete: draft,
        });
        s.visibility = vis;
    }

    /// Stands in for the owner's step outside MASON.
    pub fn owner_publishes(&self, tag: &str) {
        let mut s = self.s.lock().unwrap();
        if s.tag == tag {
            s.visibility = Some(Visibility::Published);
        }
    }

    pub fn deleted(&self) -> Vec<String> {
        self.s.lock().unwrap().deleted.clone()
    }

    fn evidence(&self) -> RunEvidence {
        self.s
            .lock()
            .unwrap()
            .evidence
            .clone()
            .unwrap_or(RunEvidence {
                run: RunEnd::Running,
                upload_started: false,
                destinations: vec![],
                draft_complete: false,
            })
    }

    fn known(&self, run: &RunRef) -> Result<(), ApiError> {
        if self.s.lock().unwrap().run.as_deref() == Some(run.0.as_str()) {
            Ok(())
        } else {
            Err(ApiError::new(ErrorKind::NotFound, "no such run"))
        }
    }
}

impl Default for FakeRelease {
    fn default() -> Self {
        Self::new()
    }
}

impl ReleaseProvider for FakeRelease {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn plan(&self, r: &ReleaseRef) -> Result<Plan, ApiError> {
        let mut p = Plan {
            would_run: vec!["build".into(), "destinations".into(), "draft".into()],
            missing: vec![],
        };
        if r.sha.is_empty() {
            p.missing.push("sha".into());
        }
        if r.tag.is_empty() {
            p.missing.push("tag".into());
        }
        Ok(p)
    }
    fn start(&self, r: &ReleaseRef) -> Result<RunRef, ApiError> {
        let mut s = self.s.lock().unwrap();
        s.runs_started += 1;
        s.tag = r.tag.clone();
        s.sha = r.sha.clone();
        let id = format!("run-{}", s.runs_started);
        s.run = Some(id.clone());
        s.visibility = Some(Visibility::Draft);
        Ok(RunRef(id))
    }
    fn locate(&self, tag: &str, sha: &str) -> Result<Option<RunRef>, ApiError> {
        let s = self.s.lock().unwrap();
        Ok(match &s.run {
            Some(r) if s.tag == tag && s.sha == sha => Some(RunRef(r.clone())),
            _ => None,
        })
    }
    fn poll(&self, run: &RunRef) -> Result<RunSnapshot, ApiError> {
        self.known(run)?;
        let state = match self.evidence().run {
            RunEnd::Running => RunState::Running,
            RunEnd::Succeeded => RunState::Succeeded,
            RunEnd::Failed => RunState::Failed,
            RunEnd::Cancelled => RunState::Cancelled,
            RunEnd::Unseen => RunState::Pending,
        };
        Ok(RunSnapshot {
            state,
            steps: vec![],
            jobs: vec![],
            log_tail: Some("fake log".into()),
            warnings: vec![],
        })
    }
    fn artifacts(&self, run: &RunRef) -> Result<Vec<Artifact>, ApiError> {
        self.known(run)?;
        Ok(vec![Artifact {
            name: "app.ipa".into(),
            url: "fake://app.ipa".into(),
            size: 0,
            sha256: None,
        }])
    }
    fn outcome(&self, run: &RunRef) -> Result<RunEvidence, ApiError> {
        self.known(run)?;
        Ok(self.evidence())
    }
    fn rerun_failed(&self, run: &RunRef) -> Result<RunRef, ApiError> {
        self.known(run)?;
        let mut s = self.s.lock().unwrap();
        s.runs_started += 1;
        let id = format!("run-{}", s.runs_started);
        s.run = Some(id.clone());
        s.evidence = None;
        Ok(RunRef(id))
    }
    fn cancel(&self, run: &RunRef) -> Result<bool, ApiError> {
        self.known(run)?;
        let over = self.evidence().run != RunEnd::Running;
        if !over {
            self.s.lock().unwrap().evidence = Some(RunEvidence {
                run: RunEnd::Cancelled,
                upload_started: false,
                destinations: vec![],
                draft_complete: false,
            });
        }
        Ok(!over)
    }
    fn resume(&self, tag: &str) -> Result<Option<RunRef>, ApiError> {
        let s = self.s.lock().unwrap();
        Ok(match &s.run {
            Some(r) if s.tag == tag => Some(RunRef(r.clone())),
            _ => None,
        })
    }
    fn visibility(&self, tag: &str) -> Result<Visibility, ApiError> {
        let s = self.s.lock().unwrap();
        Ok(if s.tag == tag {
            s.visibility.unwrap_or(Visibility::Missing)
        } else {
            Visibility::Missing
        })
    }
    fn delete_draft(&self, tag: &str, by: DeleteBy) -> Result<(), ApiError> {
        let mut s = self.s.lock().unwrap();
        match s.visibility {
            Some(Visibility::Draft) if s.tag == tag => {}
            Some(Visibility::Published) if s.tag == tag => {
                return Err(invalid("a published release is not deleted"))
            }
            _ => return Err(ApiError::new(ErrorKind::NotFound, "no such draft")),
        }
        if by == DeleteBy::RunnerFailedBeforeUpload {
            let ev = s.evidence.as_ref();
            let before = ev.is_some_and(|e| classify(e) == Some(Outcome::FailedBeforeUpload));
            if !before {
                return Err(invalid(
                    "the runner deletes only a failed-before-upload draft",
                ));
            }
        }
        s.visibility = Some(Visibility::Missing);
        s.deleted.push(tag.into());
        Ok(())
    }
}
