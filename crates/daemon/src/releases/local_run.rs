// SPDX-License-Identifier: GPL-3.0-or-later

//! The runner's side of building a dropped job on this Mac (task 4335, decision 4214): what the
//! build's record says about its local jobs, which job may be built here, and filling the draft
//! the workflow left empty. The command and its credentials are `local_job.rs`.
//!
//! A local job is kept as entries of the build's run list, `<state> · <job> · <detail>`, so it
//! outlives a restart. `tried` (with the run's attempt) is recorded before anything is done and
//! `started` before the command starts. A job that may have uploaded is never started twice; one
//! a restart interrupted before that is started again.
//!
//! GitHub does not say which job needs which, so the recipe's `needs` does: a skipped job whose
//! needs were dropped or built here is built here after them.

use super::local_job::{Built, JobRun, Watch};
use super::runner::{build_key, Job, RunError, Runner, JOB_STEP};
use mason_adapter_api::release_provider::{Ran, ReleaseRef, RunRef, NEVER_GOT_A_RUNNER};
use mason_core::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The step of a record's run entries about local jobs.
pub const LOCAL_STEP: &str = "local";
const PROVIDER: &str = "mason-local";
const SEP: &str = " · ";
const STARTED: &str = "started";
const PASSED: &str = "passed";
const TRIED: &str = "tried";
const INTERRUPTED: &str = "interrupted";
const NO_ROOM: &str = "noroom";
/// Failed local builds of one job before only GitHub is left; an owner retry starts over.
const TRIES: usize = 2;
/// How the build's waiting text and its alert begin while this Mac stands in for GitHub.
pub const NO_MAC: &str = "GitHub had no Mac";
const FAILED: &str = "failed";
const UNCONFIRMED: &str = "unconfirmed";
/// Most bytes one of the run's artifacts may unpack to.
const UNPACK_CAP: u64 = 8 * 1024 * 1024 * 1024;

/// Unpack a downloaded archive into the new folder `into`; no path may leave it.
fn unpack(zip: &Path, into: &Path) -> Result<(), String> {
    let data = std::fs::read(zip).map_err(|e| e.to_string())?;
    crate::cifiles::unpack_capped(&data, into, UNPACK_CAP, UNPACK_CAP, UNPACK_CAP, &|_| Ok(()))?;
    Ok(())
}

/// The latest `(state, detail)` of each local job of the build.
pub(super) fn marks(r: &BuildRecord) -> BTreeMap<&str, (&str, &str)> {
    let mut out = BTreeMap::new();
    for x in r.runs.iter().filter(|x| x.step == LOCAL_STEP) {
        let mut parts = x.run_id.splitn(3, SEP);
        if let (Some(state), Some(job)) = (parts.next(), parts.next()) {
            out.insert(job, (state, parts.next().unwrap_or_default()));
        }
    }
    out
}

/// The jobs built here.
pub(super) fn passed(r: &BuildRecord) -> Vec<String> {
    marks(r)
        .into_iter()
        .filter(|(_, (state, _))| *state == PASSED)
        .map(|(job, _)| job.to_string())
        .collect()
}

/// What the step `job:<name>` of a job built here shows.
pub(super) fn built_here(r: &BuildRecord, step: &str) -> Option<String> {
    let job = step.strip_prefix(JOB_STEP)?;
    let (state, xcode) = *marks(r).get(job)?;
    (state == PASSED).then(|| format!("built on this Mac ({xcode})"))
}

/// Why the build is `unconfirmed` because of a local job.
pub(super) fn in_doubt(r: &BuildRecord) -> Option<String> {
    marks(r)
        .into_iter()
        .find(|(_, (state, _))| *state == UNCONFIRMED)
        .map(|(job, (_, why))| {
            format!(
                "{job} may have uploaded from this Mac ({why}): look at the store before \
                 building again"
            )
        })
}

/// May `job` be tried here (again)? `attempt` is the run's; `last` says GitHub cannot go on.
fn may_try(r: &BuildRecord, job: &str, attempt: u32, last: bool) -> bool {
    let (mut failed, mut tried, mut state) = (0, 0, "");
    for x in &r.runs {
        if x.step == super::alerts::RETRY_MARK {
            (failed, tried, state) = (0, 0, "");
            continue;
        }
        let mut parts = x.run_id.splitn(3, SEP);
        if x.step != LOCAL_STEP || parts.nth(1) != Some(job) {
            continue;
        }
        state = x.run_id.split(SEP).next().unwrap_or_default();
        match state {
            FAILED => failed += 1,
            TRIED => tried = parts.next().and_then(|a| a.parse().ok()).unwrap_or(0),
            _ => {}
        }
    }
    match state {
        PASSED | UNCONFIRMED => false,
        _ if failed >= TRIES => false,
        "" | TRIED | INTERRUPTED => true,
        _ => last || attempt > tried,
    }
}

/// What can be built here now, and what cannot.
#[derive(Default)]
pub(super) struct LocalPlan {
    /// The jobs to build, each after what it needs, with the run's attempt.
    pub build: Vec<(String, u32)>,
    /// The jobs that still need GitHub.
    pub left: Vec<String>,
}

/// What building the dropped jobs here led to, when the run is not simply looked at again.
pub(super) enum LocalEnd {
    Cancelled,
    Unconfirmed(String),
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(list) = std::fs::read_dir(dir) else {
        return;
    };
    for e in list.flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&e.path(), out),
            Ok(t) if t.is_file() => out.push(e.path()),
            _ => {}
        }
    }
}

fn base_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Runner {
    fn mark_local(
        &self,
        r: &BuildRecord,
        state: &str,
        job: &str,
        detail: &str,
    ) -> Result<(), RunError> {
        self.emit(EventKind::ReleaseProviderRunAttached {
            project: r.project,
            train: r.train.clone(),
            build: r.build,
            step: LOCAL_STEP.into(),
            provider: PROVIDER.into(),
            run_id: [state, job, detail].join(SEP),
            url: String::new(),
        })
    }

    /// Does the job `name` upload to a store?
    fn uploads(&self, name: &str) -> bool {
        self.local
            .as_ref()
            .and_then(|l| l.recipe(name))
            .is_some_and(|x| x.uploads)
            || self
                .provider
                .mapped_step(name)
                .is_some_and(|s| s.starts_with("destinations"))
    }

    /// An upload from this Mac happened, or may have.
    pub(super) fn local_uploaded(&self, r: &BuildRecord) -> bool {
        marks(r).into_iter().any(|(job, (state, _))| {
            let marked = self
                .local
                .as_ref()
                .is_some_and(|l| l.upload_begun(&r.tag, job));
            state == UNCONFIRMED || (state == PASSED && (marked || self.uploads(job)))
        })
    }

    /// Close the jobs a daemon that is gone left `started`. The build's lock is held, so no
    /// thread of this daemon is running them.
    pub(super) fn recover_local(&self, job: &Job, build: u64) -> Result<(), RunError> {
        let r = self.record(job, build)?;
        let open: Vec<String> = marks(&r)
            .into_iter()
            .filter(|(_, (state, _))| *state == STARTED)
            .map(|(name, _)| name.to_string())
            .collect();
        for name in open {
            let why = "a restart interrupted it";
            // With no recipes left to ask, nothing says it did not upload.
            let doubt = self.local.as_ref().is_none_or(|l| {
                // First the orphan is stopped: only then is the mark final.
                l.recover();
                l.may_have_uploaded(&r.tag, &name, self.uploads(&name))
            });
            let state = if doubt { UNCONFIRMED } else { INTERRUPTED };
            self.mark_local(&r, state, &name, why)?;
        }
        Ok(())
    }

    /// What of `run`'s lost jobs can be built here. A job is lost when no runner took it, or
    /// when it was skipped for one that was. `last`: GitHub cannot go on.
    pub(super) fn local_plan(
        &self,
        job: &Job,
        build: u64,
        run: &RunRef,
        dropped: &[String],
        last: bool,
    ) -> Result<LocalPlan, RunError> {
        let left = dropped.to_vec();
        let Some(local) = &self.local else {
            return Ok(LocalPlan {
                left,
                ..LocalPlan::default()
            });
        };
        let r = self.record(job, build)?;
        let here = passed(&r);
        let failures = self.provider.failures(run).ok().flatten();
        let ends = self
            .provider
            .job_ends(run)
            .ok()
            .flatten()
            .unwrap_or_default();
        let draft = |n: &str| self.provider.mapped_step(n).is_some_and(|s| s == "draft");
        // (name, the run's attempt, skipped)
        let mut wanted: Vec<(String, u32, bool)> = vec![];
        for x in failures.iter().flat_map(|f| &f.runs) {
            for j in &x.failed {
                let lost = j.infra.as_deref() == Some(NEVER_GOT_A_RUNNER) && j.step.is_none();
                if lost && !here.contains(&j.name) && !wanted.iter().any(|w| w.0 == j.name) {
                    wanted.push((j.name.clone(), x.attempt, false));
                }
            }
        }
        // Lost jobs, and what may have been skipped for them.
        let mut gone: Vec<String> = wanted.iter().map(|w| w.0.clone()).collect();
        gone.extend(here.iter().cloned());
        for (name, attempt) in &ends.skipped {
            let mapped = self.provider.mapped_step(name).is_some();
            let needs = local.recipe(name).map(|x| &x.needs);
            // Skipped for a reason of its own: everything it needs passed on GitHub.
            let own =
                needs.is_some_and(|n| !n.is_empty() && n.iter().all(|n| ends.passed.contains(n)));
            if mapped && !own && !draft(name) && !here.contains(name) {
                wanted.push((name.clone(), *attempt, true));
            }
        }
        let may = |name: &str, attempt: u32| {
            let Some(recipe) = local.recipe(name) else {
                return false;
            };
            if !may_try(&r, name, attempt, last) {
                return false;
            }
            // No attempt of it may have run an upload; a job that uploads, no step at all.
            attempt <= 1
                || match self.provider.ran_before(run, name) {
                    Ok(Some(Ran::Nothing)) => true,
                    Ok(Some(Ran::Steps)) => !(self.uploads(name) || recipe.marks_upload),
                    _ => false,
                }
        };
        let mut chosen: Vec<(String, u32)> = vec![];
        loop {
            let has = |n: &String| chosen.iter().any(|c| &c.0 == n);
            let ready = |w: &&(String, u32, bool)| {
                let (name, attempt, skipped) = w;
                if has(name) || !may(name, *attempt) {
                    return false;
                }
                let needs = local.recipe(name).map_or(&[][..], |x| &x.needs);
                let met = needs
                    .iter()
                    .all(|n| ends.passed.contains(n) || here.contains(n) || has(n));
                // A skipped job is one of ours only when something it needs was lost.
                met && (!skipped || needs.iter().any(|n| gone.contains(n)))
            };
            // Uploads go last.
            let next = wanted
                .iter()
                .filter(ready)
                .find(|w| !self.uploads(&w.0))
                .or_else(|| wanted.iter().find(ready));
            let Some((name, attempt, _)) = next else {
                break;
            };
            chosen.push((name.clone(), *attempt));
        }
        let mut left: Vec<String> = wanted
            .iter()
            .filter(|w| !chosen.iter().any(|c| c.0 == w.0))
            .map(|w| w.0.clone())
            .collect();
        // A draft job GitHub lost is replaced by filling the draft from here.
        if !here.is_empty() || !chosen.is_empty() {
            left.retain(|n| !draft(n));
        }
        // Nothing is uploaded while GitHub still has a job to run: its rerun could reach the
        // upload again.
        if !left.is_empty() {
            let (up, rest): (Vec<_>, Vec<_>) = chosen.into_iter().partition(|c| self.uploads(&c.0));
            chosen = rest;
            left.extend(up.into_iter().map(|c| c.0));
        }
        Ok(LocalPlan {
            build: chosen,
            left,
        })
    }

    /// Why this Mac could not do what GitHub did not, for the build's reason.
    pub(super) fn local_why(&self, r: &BuildRecord, left: &[String]) -> String {
        let Some(local) = &self.local else {
            return String::new();
        };
        let marks = marks(r);
        let mut out = vec![];
        let mut without: Vec<&str> = vec![];
        for name in left {
            match marks.get(name.as_str()) {
                Some((FAILED, why)) => {
                    out.push(format!("building {name} on this Mac failed: {why}"))
                }
                _ if local.recipe(name).is_none() => without.push(name),
                _ => out.push(format!(
                    "{name} could not be built on this Mac (what it needs is missing, it ran a \
                     step before, or an upload waits for the rest)"
                )),
            }
        }
        if !without.is_empty() {
            let names = without.join(", ");
            out.push(format!(
                "no recipe here for {names}, which still needs GitHub"
            ));
        }
        out.join("; ")
    }

    /// Put what `name` needs into its `$MASON_INPUTS`: the run's artifacts, a folder each, and
    /// the files of the needed jobs built here.
    fn prepare_inputs(&self, tag: &str, run: &RunRef, name: &str) -> Result<(), String> {
        let Some(local) = &self.local else {
            return Ok(());
        };
        let inputs = local.inputs_dir(tag, name);
        let _ = std::fs::remove_dir_all(&inputs);
        std::fs::create_dir_all(&inputs).map_err(|e| e.to_string())?;
        let needs = local.recipe(name).map_or(&[][..], |x| &x.needs);
        if needs.is_empty() {
            return Ok(());
        }
        let scratch = inputs.with_extension("zips");
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        let done = (|| {
            let got = self.provider.artifact_archives(run, &scratch);
            for (artifact, zip) in got.map_err(|e| e.to_string())? {
                unpack(
                    &zip,
                    &inputs.join(super::local_job::LocalBuilds::folder(&artifact)),
                )?;
            }
            for need in needs {
                let mut made = vec![];
                walk(&local.job_files(tag, need), &mut made);
                if made.is_empty() {
                    continue;
                }
                let folder = local.recipe(need).and_then(|x| x.artifact.as_ref());
                let into = inputs.join(super::local_job::LocalBuilds::folder(
                    folder.unwrap_or(need),
                ));
                std::fs::create_dir_all(&into).map_err(|e| e.to_string())?;
                for f in made {
                    std::fs::copy(&f, into.join(base_name(&f))).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&scratch);
        done
    }

    /// Build `jobs` here, one after another. `bounded`: GitHub can still be asked, so a job
    /// does not wait for room for ever.
    pub(super) fn build_here(
        &self,
        job: &Job,
        build: u64,
        run: &RunRef,
        jobs: &[(String, u32)],
        bounded: bool,
    ) -> Result<Option<LocalEnd>, RunError> {
        let Some(local) = self.local.clone() else {
            return Ok(None);
        };
        let key = build_key(job.project, &job.train.name, build);
        let mut failed = false;
        for (name, attempt) in jobs {
            // A cancel on record from before a restart stops the next job too.
            if self.owner_cancelled(job, build)? {
                return Ok(Some(LocalEnd::Cancelled));
            }
            let r = self.record(job, build)?;
            let here = passed(&r);
            // What it needs may have just failed, and nothing is uploaded beside a failure.
            let needs = local.recipe(name).map_or(&[][..], |x| &x.needs);
            let unmet = failed
                && (self.uploads(name)
                    || needs
                        .iter()
                        .any(|n| jobs.iter().any(|j| &j.0 == n) && !here.contains(n)));
            if unmet {
                continue;
            }
            let sha = Self::tag_sha(&r);
            self.mark_local(&r, TRIED, name, &attempt.to_string())?;
            self.say_waiting(
                job,
                build,
                &format!("{NO_MAC}; building {name} on this Mac"),
            )?;
            if let Err(why) = self.prepare_inputs(&r.tag, run, name) {
                let why = format!("its inputs could not be fetched: {why}");
                self.not_built(job, build, name, &why)?;
                failed = true;
                continue;
            }
            // Looked at many times a second: the flag only, which a cancel always sets.
            let cancelled = || self.locks.cancel_asked(&key);
            let built = local.build(
                &JobRun {
                    job: name,
                    tag: &r.tag,
                    sha: &sha,
                    version: &r.version,
                    build: r.build,
                    destination: self.uploads(name),
                    bounded,
                },
                &Watch {
                    cancelled: &cancelled,
                    now_ms: &|| self.host.now_ms(),
                    rest: &|| self.host.rest(self.poll),
                    starting: &|| {
                        self.mark_local(&r, STARTED, name, "")
                            .map_err(|e| e.to_string())
                    },
                },
            );
            let _ = std::fs::remove_dir_all(local.inputs_dir(&r.tag, name));
            let started = marks(&self.record(job, build)?)
                .get(name.as_str())
                .is_some_and(|m| m.0 == STARTED);
            match built {
                Built::Passed { xcode } => {
                    self.mark_local(&r, PASSED, name, &xcode)?;
                    let step = format!("{JOB_STEP}{name}");
                    // An owner retry opens a step that failed before.
                    let now = self.record(job, build)?;
                    let open = now
                        .steps
                        .iter()
                        .any(|x| x.name == step && x.state == ReleaseStepState::Started);
                    if !open {
                        self.step_event(&now, &step, |project, train, build, step| {
                            EventKind::ReleaseStepStarted {
                                project,
                                train,
                                build,
                                step,
                            }
                        })?;
                    }
                    self.done(job, build, &step)?;
                    self.say(&r, format!("{name} built on this Mac ({xcode})"))?;
                }
                Built::NotBuilt(why) => {
                    self.not_built(job, build, name, &why)?;
                    failed = true;
                }
                Built::NoRoom => {
                    self.mark_local(&r, NO_ROOM, name, "")?;
                    self.say(
                        &r,
                        format!("this Mac had no room for {name} in 30 min; asking GitHub again"),
                    )?;
                    break;
                }
                Built::Unconfirmed(why) => {
                    self.mark_local(&r, UNCONFIRMED, name, &why)?;
                    let why = in_doubt(&self.record(job, build)?).unwrap_or(why);
                    return Ok(Some(LocalEnd::Unconfirmed(why)));
                }
                Built::Cancelled => {
                    if started {
                        self.mark_local(&r, FAILED, name, "the owner cancelled it")?;
                    }
                    return Ok(Some(LocalEnd::Cancelled));
                }
            }
        }
        self.say_waiting(job, build, "")?;
        Ok(None)
    }

    fn not_built(&self, job: &Job, build: u64, name: &str, why: &str) -> Result<(), RunError> {
        let r = self.record(job, build)?;
        self.mark_local(&r, FAILED, name, why)?;
        self.say(&r, format!("{name} was not built on this Mac ({why})"))
    }

    fn say(&self, r: &BuildRecord, line: String) -> Result<(), RunError> {
        self.note(r, &[line])
            .map_err(|s| RunError::Infrastructure(s.reason))
    }

    /// Put into the draft what the workflow's draft job would have: the artifacts of the jobs
    /// GitHub passed and the files made here, those `[train.assets] patterns` names.
    pub(super) fn fill_draft(
        &self,
        job: &Job,
        r: &BuildRecord,
        run: &RunRef,
        rel: &ReleaseRef,
    ) -> Result<(), String> {
        let local = self
            .local
            .as_ref()
            .ok_or("the recipes are no longer configured")?;
        let files = local.files_dir(&r.tag);
        let scratch = files.with_file_name("fill");
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        let done = (|| {
            let want = mason_releases::assets::expected(&job.train, &rel.version, r.build);
            let mut found = vec![];
            for (i, (_, zip)) in self
                .provider
                .artifact_archives(run, &scratch)
                .map_err(|e| e.to_string())?
                .into_iter()
                .enumerate()
            {
                let into = scratch.join(format!("unpacked-{i}"));
                unpack(&zip, &into)?;
                walk(&into, &mut found);
            }
            // Last, so a file made here replaces an artifact's of the same name.
            walk(&files, &mut found);
            let all: BTreeMap<String, PathBuf> =
                found.into_iter().map(|p| (base_name(&p), p)).collect();
            let wanted = |name: &str| {
                let name = name
                    .strip_suffix(mason_releases::assets::SIGNATURE)
                    .unwrap_or(name);
                want.iter()
                    .any(|p| mason_releases::downloads::glob_match(p, name))
            };
            for (name, path) in all.iter().filter(|(n, _)| wanted(n)) {
                self.provider
                    .upload_asset(&rel.tag, name, path)
                    .map_err(|e| format!("{name} was not uploaded: {e}"))?;
            }
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&scratch);
        done
    }
}
