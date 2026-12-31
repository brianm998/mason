// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(dead_code)]

//! A scripted release provider for tests (task 1687). It lives here, not in `crates/testing`.

use mason_adapter_api::http::Recorded;
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::{ApiError, ErrorKind};
use mason_adapters::github::{GitHub, TokenRef};
use mason_adapters::github_release::{GitHubRelease, Train, TrainInputs, TrainWorkflow};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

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
    /// Drafts made by `create_draft`, in order (the tag of each).
    drafts_created: Vec<String>,
    create_calls: u32,
    /// The errors the next `create_draft` calls answer, first first.
    create_errors: VecDeque<ApiError>,
    /// What the forge says about the draft's `make_latest`; always false here.
    pub_latest: bool,
    /// What the run `rerun_failed` starts reports (default: still running).
    after_rerun: VecDeque<(RunEvidence, Option<Visibility>, Option<RunFailures>)>,
    /// What `failures` reports (default: the provider cannot say).
    failures: Option<RunFailures>,
    /// Looks at `failures` after a rerun that still show the old attempt, and what follows.
    lag: u32,
    lagging: Option<(RunEvidence, Option<Visibility>, Option<RunFailures>)>,
    cancels: u32,
    no_rerun: bool,
    /// The provider cannot be asked what became of a run.
    outage: bool,
    /// The errors the next `rerun_failed` calls answer, first first.
    rerun_errors: VecDeque<ApiError>,
    reruns: u32,
    /// The jobs `rerun_jobs` was asked to run again, in order.
    job_reruns: Vec<String>,
    /// Earlier tags this fake has seen, with what the forge says of each (one build's tag is
    /// current at a time; a new tag moves the old one here).
    archive: Vec<(String, Visibility)>,
    /// The provider's `[release.steps]`, when it maps names, and the jobs its runs show: the
    /// draft is then complete only when a name mapped to `draft` is one of them.
    mapping: Option<Vec<(String, String)>>,
    jobs: Vec<String>,
    /// What `failed_job_log` answers; `Err` is why it cannot be read.
    job_log: Option<Result<String, String>>,
    /// The names `draft_assets` lists for the current tag.
    assets: Vec<String>,
    /// The bytes of the one artifact archive the run has.
    archive_zip: Option<Vec<u8>>,
    /// The jobs the run skipped, and what earlier attempts of a job ran.
    skipped: Vec<String>,
    earlier: Vec<(String, Ran)>,
    /// What `upload_asset` was given: the name and the bytes.
    uploads: Vec<(String, Vec<u8>)>,
    /// What `ran_jobs` answers, and how often it was asked.
    ran: Vec<RanJob>,
    ran_asked: u32,
}

impl State {
    /// Make `tag` the current one, keeping what was current in the archive.
    fn switch_to(&mut self, tag: &str) {
        if self.tag == tag {
            return;
        }
        if let (false, Some(v)) = (self.tag.is_empty(), self.visibility) {
            let old = std::mem::take(&mut self.tag);
            self.archive.push((old, v));
        }
        if let Some(i) = self.archive.iter().position(|(t, _)| t == tag) {
            let (_, v) = self.archive.remove(i);
            self.visibility = Some(v);
        } else {
            self.visibility = None;
        }
        self.tag = tag.to_string();
        self.run = None;
    }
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

    /// The jobs every build from here on is said to have run.
    pub fn script_jobs(&self, jobs: Vec<RanJob>) {
        self.s.lock().unwrap().ran = jobs;
    }

    pub fn ran_jobs_asked(&self) -> u32 {
        self.s.lock().unwrap().ran_asked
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

    /// What the run that `rerun_failed` starts will report; the next `script` call's
    /// evidence is taken for it instead of the current one.
    pub fn script_after_rerun(&self, sc: Scenario) {
        let before = {
            let s = self.s.lock().unwrap();
            (s.evidence.clone(), s.visibility)
        };
        self.script(sc);
        let mut s = self.s.lock().unwrap();
        let ev = s.evidence.take().unwrap();
        let vis = s.visibility;
        s.after_rerun.push_back((ev, vis, None));
        s.evidence = before.0;
        s.visibility = before.1;
    }

    /// The destinations the scripted run reports, in place of the scenario's own.
    pub fn set_destinations(&self, list: &[(&str, DestinationState)]) {
        let mut s = self.s.lock().unwrap();
        let e = s.evidence.as_mut().expect("script a scenario first");
        e.destinations = list.iter().map(|(n, st)| dest(n, *st)).collect();
    }

    /// `outcome` answers an outage until it is turned off.
    pub fn outage(&self, on: bool) {
        self.s.lock().unwrap().outage = on;
    }

    /// What `failures` reports now.
    pub fn set_failures(&self, f: RunFailures) {
        self.s.lock().unwrap().failures = Some(f);
    }

    /// The log of any failed job, or why it cannot be read.
    pub fn set_job_log(&self, log: Result<&str, &str>) {
        let own = log.map(String::from).map_err(String::from);
        self.s.lock().unwrap().job_log = Some(own);
    }

    /// A further attempt: what the next rerun not yet scripted will report.
    pub fn script_attempt(&self, sc: Scenario, f: RunFailures) {
        self.script_after_rerun(sc);
        self.s.lock().unwrap().after_rerun.back_mut().unwrap().2 = Some(f);
    }

    /// After a rerun the old attempt is still shown for this many looks at `failures`.
    pub fn lag_reruns(&self, looks: u32) {
        self.s.lock().unwrap().lag = looks;
    }

    pub fn cancels(&self) -> u32 {
        self.s.lock().unwrap().cancels
    }

    /// The provider cannot run failed jobs again.
    pub fn refuse_rerun(&self) {
        self.s.lock().unwrap().no_rerun = true;
    }

    /// The next `rerun_failed` fails with an error of `kind`; later ones are answered.
    pub fn fail_next_rerun(&self, kind: ErrorKind, detail: &str) {
        let e = ApiError::new(kind, detail);
        self.s.lock().unwrap().rerun_errors.push_back(e);
    }

    pub fn reruns(&self) -> u32 {
        self.s.lock().unwrap().reruns
    }

    pub fn job_reruns(&self) -> Vec<String> {
        self.s.lock().unwrap().job_reruns.clone()
    }

    /// Stands in for the owner's step outside MASON.
    pub fn owner_publishes(&self, tag: &str) {
        let mut s = self.s.lock().unwrap();
        if s.tag == tag {
            s.visibility = Some(Visibility::Published);
        } else if let Some(a) = s.archive.iter_mut().find(|(t, _)| t == tag) {
            a.1 = Visibility::Published;
        }
    }

    /// Stands in for the owner deleting a draft on the forge.
    pub fn owner_deletes(&self, tag: &str) {
        let mut s = self.s.lock().unwrap();
        if s.tag == tag {
            s.visibility = Some(Visibility::Missing);
        } else if let Some(a) = s.archive.iter_mut().find(|(t, _)| t == tag) {
            a.1 = Visibility::Missing;
        }
    }

    /// A draft MASON did not make (no build record), sitting on the forge.
    pub fn foreign_draft(&self, tag: &str) {
        self.s
            .lock()
            .unwrap()
            .archive
            .push((tag.to_string(), Visibility::Draft));
    }

    /// Set (or correct) the mapped names, one workflow `release.yml`.
    pub fn set_mapping(&self, steps: &[(&str, &str)]) {
        let own = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
        self.s.lock().unwrap().mapping = Some(steps.iter().map(own).collect());
    }

    /// The jobs a run shows.
    pub fn set_jobs(&self, jobs: &[&str]) {
        self.s.lock().unwrap().jobs = jobs.iter().map(|j| j.to_string()).collect();
    }

    fn draft_job_seen(s: &State) -> Option<bool> {
        let m = s.mapping.as_ref()?;
        Some(m.iter().any(|(k, v)| v == "draft" && s.jobs.contains(k)))
    }

    /// The asset names the draft carries (none by default).
    pub fn set_assets(&self, names: &[&str]) {
        self.s.lock().unwrap().assets = names.iter().map(|n| n.to_string()).collect();
    }

    /// The run has one artifact archive with these bytes.
    pub fn set_archive(&self, zip: Vec<u8>) {
        self.s.lock().unwrap().archive_zip = Some(zip);
    }

    /// The jobs GitHub skipped on every attempt.
    pub fn set_skipped(&self, jobs: &[&str]) {
        self.s.lock().unwrap().skipped = jobs.iter().map(|j| j.to_string()).collect();
    }

    /// What an earlier attempt of `job` ran.
    pub fn set_ran(&self, job: &str, ran: Ran) {
        self.s.lock().unwrap().earlier.push((job.into(), ran));
    }

    pub fn uploads(&self) -> Vec<(String, Vec<u8>)> {
        self.s.lock().unwrap().uploads.clone()
    }

    /// The tags `create_draft` actually created (a find is not a creation).
    pub fn drafts_created(&self) -> Vec<String> {
        self.s.lock().unwrap().drafts_created.clone()
    }

    /// The next `create_draft` fails with an error of `kind`; later ones are answered.
    pub fn fail_next_create(&self, kind: ErrorKind) {
        let e = ApiError::new(kind, "no answer");
        self.s.lock().unwrap().create_errors.push_back(e);
    }

    pub fn create_calls(&self) -> u32 {
        self.s.lock().unwrap().create_calls
    }

    pub fn marked_latest(&self) -> bool {
        self.s.lock().unwrap().pub_latest
    }

    pub fn runs_started(&self) -> u32 {
        self.s.lock().unwrap().runs_started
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
    fn ran_jobs(&self, _run: &RunRef) -> Result<Option<Vec<RanJob>>, ApiError> {
        let mut s = self.s.lock().unwrap();
        s.ran_asked += 1;
        Ok(Some(s.ran.clone()))
    }
    fn create_draft(&self, r: &ReleaseRef) -> Result<Draft, ApiError> {
        let mut s = self.s.lock().unwrap();
        s.create_calls += 1;
        if let Some(e) = s.create_errors.pop_front() {
            return Err(e);
        }
        s.switch_to(&r.tag);
        let exists = s.tag == r.tag
            && matches!(
                s.visibility,
                Some(Visibility::Draft) | Some(Visibility::Published)
            );
        if exists {
            return Ok(Draft {
                tag: r.tag.clone(),
                id: Some(1),
                created: false,
            });
        }
        s.sha = r.sha.clone();
        s.visibility = Some(Visibility::Draft);
        s.drafts_created.push(r.tag.clone());
        Ok(Draft {
            tag: r.tag.clone(),
            id: Some(1),
            created: true,
        })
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
        s.switch_to(&r.tag);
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
    fn run_url(&self, run: &RunRef) -> Result<Option<String>, ApiError> {
        self.known(run)?;
        Ok(Some("https://forge.test/runs/1".into()))
    }
    fn outcome(&self, run: &RunRef) -> Result<RunEvidence, ApiError> {
        if self.s.lock().unwrap().outage {
            return Err(ApiError::new(ErrorKind::Unavailable, "the forge is down"));
        }
        self.known(run)?;
        let mut e = self.evidence();
        if let Some(seen) = Self::draft_job_seen(&self.s.lock().unwrap()) {
            e.draft_complete &= seen;
        }
        Ok(e)
    }
    fn check_step_names(&self, workflows: &[(String, String)]) -> Option<NameCheck> {
        let steps = self.s.lock().unwrap().mapping.clone()?;
        let train = Train {
            workflows: vec![TrainWorkflow {
                file: "release.yml".into(),
                required: true,
            }],
            dispatch: false,
            inputs: TrainInputs::default(),
            steps,
        };
        let gh = GitHubRelease::new(
            GitHub::new(
                Arc::new(Recorded::from_json("[]").unwrap()),
                "https://api.github.com",
                "o/r",
                TokenRef::Env("NONE".into()),
            ),
            train,
            std::env::temp_dir(),
            "main".into(),
        );
        gh.check_step_names(workflows)
    }
    fn draft_unseen(&self, run: &RunRef) -> Result<Option<DraftUnseen>, ApiError> {
        self.known(run)?;
        let s = self.s.lock().unwrap();
        Ok(
            (Self::draft_job_seen(&s) == Some(false)).then(|| DraftUnseen {
                mapped: s
                    .mapping
                    .iter()
                    .flatten()
                    .filter(|(_, v)| v == "draft")
                    .map(|(k, _)| k.clone())
                    .collect(),
                jobs: s.jobs.clone(),
            }),
        )
    }
    fn failures(&self, run: &RunRef) -> Result<Option<RunFailures>, ApiError> {
        self.known(run)?;
        let mut s = self.s.lock().unwrap();
        if s.lagging.is_some() {
            if s.lag == 0 {
                let (e, v, f) = s.lagging.take().unwrap();
                s.evidence = Some(e);
                s.visibility = v.or(s.visibility);
                s.failures = f;
            } else {
                s.lag -= 1;
            }
        }
        Ok(s.failures.clone())
    }
    fn failed_job_log(&self, run: &RunRef, _job: &str) -> Result<Option<String>, ApiError> {
        self.known(run)?;
        match self.s.lock().unwrap().job_log.clone() {
            Some(Ok(text)) => Ok(Some(text)),
            Some(Err(why)) => Err(ApiError::new(ErrorKind::Unavailable, why)),
            None => Ok(None),
        }
    }
    fn rerun_reporting(&self, run: &RunRef) -> Result<Rerun, ApiError> {
        let green =
            self.s.lock().unwrap().mapping.is_some() && self.evidence().run == RunEnd::Succeeded;
        let run = if green {
            run.clone()
        } else {
            self.rerun_failed(run)?
        };
        Ok(Rerun {
            run,
            accepted: !green,
            refused: vec![],
        })
    }
    fn rerun_failed(&self, run: &RunRef) -> Result<RunRef, ApiError> {
        self.known(run)?;
        let mut s = self.s.lock().unwrap();
        if let Some(e) = s.rerun_errors.pop_front() {
            return Err(e);
        }
        if s.no_rerun {
            return Err(invalid("this provider cannot run failed jobs again"));
        }
        s.runs_started += 1;
        s.reruns += 1;
        let id = format!("run-{}", s.runs_started);
        s.run = Some(id.clone());
        match s.after_rerun.pop_front() {
            Some(next) if s.lag > 0 => s.lagging = Some(next),
            Some((e, v, f)) => {
                s.evidence = Some(e);
                s.visibility = v.or(s.visibility);
                s.failures = f;
            }
            None => s.evidence = None,
        }
        Ok(RunRef(id))
    }
    fn rerun_jobs(&self, run: &RunRef, jobs: &[String]) -> Result<Vec<(String, String)>, ApiError> {
        self.known(run)?;
        let mut s = self.s.lock().unwrap();
        let runs = s.failures.clone().unwrap_or_default().runs;
        let asked: Vec<(String, String)> = runs
            .iter()
            .filter_map(|x| {
                let lost = |n: &&String| x.failed.iter().any(|j| j.name == **n);
                Some((x.id.clone(), jobs.iter().find(lost)?.clone()))
            })
            .collect();
        s.job_reruns.extend(asked.iter().map(|x| x.1.clone()));
        match s.after_rerun.pop_front() {
            Some(next) if s.lag > 0 => s.lagging = Some(next),
            Some((e, v, f)) => {
                s.evidence = Some(e);
                s.visibility = v.or(s.visibility);
                s.failures = f;
            }
            // Nothing scripted: no runner took the job this time either, so the next
            // attempt ends as this one did.
            None => {
                for x in s.failures.iter_mut().flat_map(|f| &mut f.runs) {
                    if asked.iter().any(|a| a.0 == x.id) {
                        x.attempt += 1;
                    }
                }
            }
        }
        Ok(asked)
    }
    fn mapped_step(&self, job: &str) -> Option<String> {
        let s = self.s.lock().unwrap();
        let found = s.mapping.iter().flatten().find(|(k, _)| k == job);
        found.map(|(_, v)| v.clone())
    }
    fn settled_with(
        &self,
        run: &RunRef,
        passed: &[String],
    ) -> Result<Option<RunEvidence>, ApiError> {
        self.known(run)?;
        let mut e = self.evidence();
        let s = self.s.lock().unwrap();
        let left = s
            .failures
            .iter()
            .flat_map(|f| &f.runs)
            .flat_map(|x| &x.failed)
            .any(|j| !passed.contains(&j.name));
        e.run = if left {
            RunEnd::Failed
        } else {
            RunEnd::Succeeded
        };
        e.destinations = s
            .mapping
            .iter()
            .flatten()
            .filter(|(k, _)| passed.contains(k))
            .filter_map(|(_, v)| v.strip_prefix("destinations:"))
            .map(|n| dest(n, DestinationState::Confirmed))
            .collect();
        e.upload_started = !e.destinations.is_empty();
        Ok(Some(e))
    }
    fn job_ends(&self, run: &RunRef) -> Result<Option<JobEnds>, ApiError> {
        self.known(run)?;
        let s = self.s.lock().unwrap();
        let attempt = s.failures.iter().flat_map(|f| &f.runs).map(|x| x.attempt);
        let attempt = attempt.max().unwrap_or(1);
        Ok(Some(JobEnds {
            passed: vec![],
            skipped: s.skipped.iter().map(|j| (j.clone(), attempt)).collect(),
        }))
    }
    fn ran_before(&self, _run: &RunRef, job: &str) -> Result<Option<Ran>, ApiError> {
        let s = self.s.lock().unwrap();
        let found = s.earlier.iter().find(|x| x.0 == job);
        Ok(Some(found.map_or(Ran::Nothing, |x| x.1)))
    }
    fn artifact_archives(
        &self,
        _run: &RunRef,
        dir: &std::path::Path,
    ) -> Result<Vec<(String, std::path::PathBuf)>, ApiError> {
        let Some(zip) = self.s.lock().unwrap().archive_zip.clone() else {
            return Ok(vec![]);
        };
        let to = dir.join("1.zip");
        std::fs::write(&to, zip).map_err(|e| invalid(&e.to_string()))?;
        Ok(vec![("artifact".into(), to)])
    }
    fn upload_asset(&self, tag: &str, name: &str, file: &std::path::Path) -> Result<(), ApiError> {
        let mut s = self.s.lock().unwrap();
        if s.tag != tag || s.visibility != Some(Visibility::Draft) {
            return Err(invalid("not a draft"));
        }
        let bytes = std::fs::read(file).map_err(|e| invalid(&e.to_string()))?;
        s.uploads.retain(|u| u.0 != name);
        s.uploads.push((name.into(), bytes));
        if !s.assets.iter().any(|a| a == name) {
            s.assets.push(name.into());
        }
        Ok(())
    }
    fn cancel(&self, run: &RunRef) -> Result<bool, ApiError> {
        self.known(run)?;
        self.s.lock().unwrap().cancels += 1;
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
            s.archive
                .iter()
                .find(|(t, _)| t == tag)
                .map_or(Visibility::Missing, |(_, v)| *v)
        })
    }
    fn draft_assets(&self, tag: &str) -> Result<Vec<Artifact>, ApiError> {
        let s = self.s.lock().unwrap();
        if s.tag != tag {
            return Ok(vec![]);
        }
        Ok(s.assets
            .iter()
            .map(|n| Artifact {
                name: n.clone(),
                url: format!("fake://{tag}/{n}"),
                size: 10,
                sha256: Some("ab".repeat(32)),
            })
            .collect())
    }
    fn delete_draft(&self, tag: &str, by: DeleteBy) -> Result<(), ApiError> {
        let mut s = self.s.lock().unwrap();
        if s.tag != tag {
            let Some(a) = s.archive.iter_mut().find(|(t, _)| t == tag) else {
                return Err(ApiError::new(ErrorKind::NotFound, "no such draft"));
            };
            return match a.1 {
                Visibility::Draft => {
                    a.1 = Visibility::Missing;
                    s.deleted.push(tag.into());
                    Ok(())
                }
                Visibility::Published => Err(invalid("a published release is not deleted")),
                Visibility::Missing => Err(ApiError::new(ErrorKind::NotFound, "no such draft")),
            };
        }
        match s.visibility {
            Some(Visibility::Draft) if s.tag == tag => {}
            Some(Visibility::Published) if s.tag == tag => {
                return Err(invalid("a published release is not deleted"))
            }
            _ => return Err(ApiError::new(ErrorKind::NotFound, "no such draft")),
        }
        if by == DeleteBy::RunnerNeverStarted && s.run.is_some() {
            return Err(invalid("a run exists: not deleted as never started"));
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
