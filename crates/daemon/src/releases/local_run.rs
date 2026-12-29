// SPDX-License-Identifier: GPL-3.0-or-later

//! The runner's side of building a dropped job on this Mac (task 4335, decision 4214): what the
//! build's record says about its local jobs, which job may be built here, and filling the draft
//! the workflow left empty. The command and its credentials are `local_job.rs`.
//!
//! A local job is kept as entries of the build's run list, `<state> · <job> · <detail>`, so it
//! outlives a restart. `started` is recorded before the command starts, so no job is ever
//! started twice.

use super::local_job::{Built, JobRun, Watch};
use super::runner::{build_key, Job, RunError, Runner, JOB_STEP};
use mason_adapter_api::release_provider::{ReleaseRef, RunRef, NEVER_GOT_A_RUNNER};
use mason_core::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The step of a record's run entries about local jobs.
pub const LOCAL_STEP: &str = "local";
const PROVIDER: &str = "mason-local";
const SEP: &str = " · ";
const STARTED: &str = "started";
const PASSED: &str = "passed";
const FAILED: &str = "failed";
const UNCONFIRMED: &str = "unconfirmed";
/// Most bytes one of the run's artifacts may unpack to.
const UNPACK_CAP: u64 = 8 * 1024 * 1024 * 1024;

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
        marks(r)
            .into_iter()
            .any(|(job, (state, _))| state == UNCONFIRMED || (state == PASSED && self.uploads(job)))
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
                l.recover();
                self.uploads(&name) || l.upload_begun(&r.tag, &name)
            });
            self.mark_local(&r, if doubt { UNCONFIRMED } else { FAILED }, &name, why)?;
        }
        Ok(())
    }

    /// The jobs of `run` to build here: each has a recipe, was never taken by a runner on the
    /// run's first attempt (so no attempt of it ever ran a step) and was not tried here.
    pub(super) fn local_candidates(
        &self,
        job: &Job,
        build: u64,
        run: &RunRef,
    ) -> Result<Vec<String>, RunError> {
        let Some(local) = &self.local else {
            return Ok(vec![]);
        };
        let r = self.record(job, build)?;
        let tried = marks(&r);
        let Ok(Some(failures)) = self.provider.failures(run) else {
            return Ok(vec![]);
        };
        let mut out: Vec<String> = vec![];
        for x in failures.runs.iter().filter(|x| x.attempt == 1) {
            for j in &x.failed {
                if j.infra.as_deref() == Some(NEVER_GOT_A_RUNNER)
                    && j.step.is_none()
                    && local.recipe(&j.name).is_some()
                    && !tried.contains_key(j.name.as_str())
                    && !out.contains(&j.name)
                {
                    out.push(j.name.clone());
                }
            }
        }
        Ok(out)
    }

    /// Build `names` here, one after another.
    pub(super) fn build_here(
        &self,
        job: &Job,
        build: u64,
        names: &[String],
    ) -> Result<Option<LocalEnd>, RunError> {
        let Some(local) = self.local.clone() else {
            return Ok(None);
        };
        let key = build_key(job.project, &job.train.name, build);
        for name in names {
            // A cancel on record from before a restart stops the next job too.
            if self.owner_cancelled(job, build)? {
                return Ok(Some(LocalEnd::Cancelled));
            }
            let r = self.record(job, build)?;
            let sha = Self::tag_sha(&r);
            self.say(
                &r,
                format!("{name} {NEVER_GOT_A_RUNNER}; building it on this Mac"),
            )?;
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
            let started = marks(&self.record(job, build)?).contains_key(name.as_str());
            match built {
                Built::Passed { xcode } => {
                    self.mark_local(&r, PASSED, name, &xcode)?;
                    let step = format!("{JOB_STEP}{name}");
                    self.step_event(&r, &step, |project, train, build, step| {
                        EventKind::ReleaseStepStarted {
                            project,
                            train,
                            build,
                            step,
                        }
                    })?;
                    self.done(job, build, &step)?;
                    self.say(&r, format!("{name} built on this Mac ({xcode})"))?;
                }
                Built::NotBuilt(why) => {
                    self.mark_local(&r, FAILED, name, &why)?;
                    self.say(
                        &r,
                        format!("{name} was not built on this Mac ({why}); asking GitHub again"),
                    )?;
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
        Ok(None)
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
            for (i, zip) in self
                .provider
                .artifact_archives(run, &scratch)
                .map_err(|e| e.to_string())?
                .into_iter()
                .enumerate()
            {
                let data = std::fs::read(&zip).map_err(|e| e.to_string())?;
                let into = scratch.join(format!("unpacked-{i}"));
                crate::cifiles::unpack_capped(
                    &data,
                    &into,
                    UNPACK_CAP,
                    UNPACK_CAP,
                    UNPACK_CAP,
                    &|_| Ok(()),
                )?;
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
