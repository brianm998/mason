// SPDX-License-Identifier: GPL-3.0-or-later

//! Tracker, git host and CI adapters that are a protocol 3 plugin (decision 0286).
//!
//! Each wrapper implements the service trait from `mason-adapter-api` by calling the
//! plugin's JSON-RPC methods (see [`crate::rpc`]), so everything that takes a
//! `dyn TrackerAdapter`, `dyn GitHostAdapter` or `dyn BuildSystemAdapter` (the pollers, the
//! landing code, the conformance kits) works with a plugin unchanged.
//!
//! The plugin process is started on first use and checked with `initialize`: its name must
//! be the manifest's and it must list what the wrapper needs in `provides`. A call that
//! times out or finds the process gone kills it; the next call starts a fresh one. A call
//! never holds more than one process at a time (a mutex), because the protocol is
//! request and answer on one pipe.

use crate::host::{self, CallError, Launch, Plugin};
use crate::rpc;
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// A plugin process on demand, speaking for one `provides` entry.
pub struct Link {
    launch: Launch,
    /// The manifest's `name`.
    plugin: String,
    protocol: u32,
    /// What `initialize` must list, e.g. `adapter:tracker:acme`.
    provides: String,
    timeout: Duration,
    live: Mutex<Option<Plugin>>,
}

impl Link {
    pub fn new(
        launch: Launch,
        plugin: &str,
        protocol: u32,
        provides: &str,
        timeout: Duration,
    ) -> Link {
        Link {
            launch,
            plugin: plugin.into(),
            protocol,
            provides: provides.into(),
            timeout,
            live: Mutex::new(None),
        }
    }

    fn start(&self) -> Result<Plugin, ApiError> {
        let down = |d: String| ApiError::new(ErrorKind::Unavailable, d);
        let mut p = Plugin::spawn(&self.launch)
            .map_err(|e| down(format!("cannot start plugin `{}`: {e}", self.plugin)))?;
        let init = host::initialize_as(&mut p, self.timeout, self.protocol).map_err(down)?;
        if init.name != self.plugin {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                format!(
                    "the plugin says it is `{}`, but its manifest says `{}`",
                    init.name, self.plugin
                ),
            ));
        }
        if !init.provides.contains(&self.provides) {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                format!(
                    "plugin `{}` does not say it provides `{}` (it says {:?})",
                    self.plugin, self.provides, init.provides
                ),
            ));
        }
        Ok(p)
    }

    /// One call. An error answer is mapped to an [`ApiError`] by its code.
    pub fn call(&self, method: &str, params: Value) -> Result<Value, ApiError> {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if live.is_none() {
            *live = Some(self.start()?);
        }
        let p = live.as_mut().expect("just started");
        match p.call(method, &params, self.timeout) {
            Ok(v) => Ok(v),
            Err(CallError::Rpc(e)) => Err(map_error(&e)),
            Err(e) => {
                // Timed out or gone: the process was killed; start a fresh one next time.
                *live = None;
                Err(ApiError::new(
                    ErrorKind::Unavailable,
                    format!("{method}: {e}"),
                ))
            }
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(mut p) = self.live.lock().unwrap_or_else(|e| e.into_inner()).take() {
            if p.shutdown(self.timeout).is_err() {
                p.kill();
            }
        }
    }
}

fn map_error(e: &rpc::RpcError) -> ApiError {
    let kind = match rpc::error_kind(e.code) {
        "not_found" => ErrorKind::NotFound,
        "invalid" => ErrorKind::Invalid,
        "auth" => ErrorKind::Auth,
        "rate_limited" => ErrorKind::RateLimited {
            retry_after_s: None,
        },
        _ => ErrorKind::Unavailable,
    };
    ApiError::new(kind, e.message.clone())
}

fn bad(what: &str, why: &str) -> ApiError {
    ApiError::new(
        ErrorKind::Unavailable,
        format!("the plugin's `{what}` answer is not what the protocol says: {why}"),
    )
}

fn flag(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn strings(v: &Value, k: &str) -> Vec<String> {
    v[k].as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// A name for the trait's `&'static str`: made once per wrapper and kept for the process.
fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

// ---- tracker -----------------------------------------------------------------------

pub struct PluginTracker {
    link: Link,
    name: &'static str,
}

impl PluginTracker {
    /// `plugin` is the manifest's name; `adapter` is the name after `adapter:tracker:`.
    pub fn new(
        launch: Launch,
        plugin: &str,
        protocol: u32,
        adapter: &str,
        timeout: Duration,
    ) -> PluginTracker {
        PluginTracker {
            link: Link::new(
                launch,
                plugin,
                protocol,
                &format!("adapter:tracker:{adapter}"),
                timeout,
            ),
            name: leak(format!("plugin:{adapter}")),
        }
    }
}

fn item_json(i: &Item) -> Value {
    json!({
        "id": i.id, "number": i.number, "title": i.title, "body": i.body,
        "priority": i.priority, "labels": i.labels, "author": i.author,
        "open": i.open, "is_pr": i.is_pr,
        "created_ms": i.created_ms, "updated_ms": i.updated_ms, "url": i.url,
    })
}

fn read_item(v: &Value) -> Result<Item, ApiError> {
    let number = v["number"]
        .as_u64()
        .ok_or_else(|| bad("tracker.list", "an item's `number` must be a whole number"))?;
    Ok(Item {
        id: v["id"]
            .as_str()
            .map_or_else(|| number.to_string(), String::from),
        number,
        title: text(v, "title"),
        body: text(v, "body"),
        priority: v["priority"].as_str().unwrap_or("normal").to_string(),
        labels: strings(v, "labels"),
        author: text(v, "author"),
        open: v.get("open").and_then(Value::as_bool).unwrap_or(true),
        is_pr: flag(v, "is_pr"),
        created_ms: v["created_ms"].as_u64().unwrap_or(0),
        updated_ms: v["updated_ms"].as_u64().unwrap_or(0),
        url: text(v, "url"),
    })
}

impl TrackerAdapter for PluginTracker {
    fn name(&self) -> &'static str {
        self.name
    }
    fn capabilities(&self) -> TrackerCaps {
        match self.link.call("tracker.capabilities", json!({})) {
            Ok(v) => TrackerCaps {
                conditional_polling: flag(&v, "conditional_polling"),
                comments: flag(&v, "comments"),
                labels: flag(&v, "labels"),
                webhooks: flag(&v, "webhooks"),
                dependencies: flag(&v, "dependencies"),
            },
            Err(_) => TrackerCaps::default(),
        }
    }
    fn list(&self, etag: Option<&str>) -> Result<Listing, ApiError> {
        let v = self.link.call("tracker.list", json!({"etag": etag}))?;
        if flag(&v, "not_modified") {
            return Ok(Listing::NotModified);
        }
        let items = v["items"]
            .as_array()
            .ok_or_else(|| bad("tracker.list", "`items` must be a list"))?
            .iter()
            .map(read_item)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Listing::Items {
            items,
            etag: v["etag"].as_str().map(String::from),
        })
    }
    fn mirror(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.link
            .call(
                "tracker.mirror",
                json!({"item": item_json(item), "note": note}),
            )
            .map(|_| ())
    }
    fn close(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.link
            .call(
                "tracker.close",
                json!({"item": item_json(item), "note": note}),
            )
            .map(|_| ())
    }
    fn blocked_by(&self, number: u64) -> Result<Vec<Blocker>, ApiError> {
        let v = self
            .link
            .call("tracker.blocked_by", json!({"number": number}))?;
        Ok(v["blockers"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|b| {
                        Some(Blocker {
                            number: b["number"].as_u64()?,
                            open: b.get("open").and_then(Value::as_bool).unwrap_or(true),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    fn set_priority(&self, number: u64, priority: &str) -> Result<(), ApiError> {
        self.link
            .call(
                "tracker.set_priority",
                json!({"number": number, "priority": priority}),
            )
            .map(|_| ())
    }
    fn comments(&self, number: u64, since_ms: u64) -> Result<Vec<Comment>, ApiError> {
        let v = self.link.call(
            "tracker.comments",
            json!({"number": number, "since_ms": since_ms}),
        )?;
        Ok(v["comments"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        let id = c["id"]
                            .as_str()
                            .map(String::from)
                            .or_else(|| c["id"].as_u64().map(|n| n.to_string()))?;
                        Some(Comment {
                            id,
                            author: text(c, "author"),
                            body: text(c, "body"),
                            at_ms: c["at_ms"].as_u64().unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    fn add_label(&self, number: u64, label: &str) -> Result<(), ApiError> {
        self.link
            .call(
                "tracker.add_label",
                json!({"number": number, "label": label}),
            )
            .map(|_| ())
    }
}

// ---- git host ----------------------------------------------------------------------

pub struct PluginHost {
    link: Link,
    name: &'static str,
}

impl PluginHost {
    /// `plugin` is the manifest's name; `adapter` is the name after `adapter:host:`.
    pub fn new(
        launch: Launch,
        plugin: &str,
        protocol: u32,
        adapter: &str,
        timeout: Duration,
    ) -> PluginHost {
        PluginHost {
            link: Link::new(
                launch,
                plugin,
                protocol,
                &format!("adapter:host:{adapter}"),
                timeout,
            ),
            name: leak(format!("plugin:{adapter}")),
        }
    }
}

impl GitHostAdapter for PluginHost {
    fn name(&self) -> &'static str {
        self.name
    }
    fn capabilities(&self) -> HostCaps {
        match self.link.call("host.capabilities", json!({})) {
            Ok(v) => HostCaps {
                pull_requests: flag(&v, "pull_requests"),
                labels: flag(&v, "labels"),
                checks: flag(&v, "checks"),
                merge_queue: flag(&v, "merge_queue"),
                create_repo: flag(&v, "create_repo"),
            },
            Err(_) => HostCaps::default(),
        }
    }
    fn create_repo(&self, req: &NewRepo) -> Result<CreatedRepo, ApiError> {
        if !self.capabilities().create_repo {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                "this host cannot create repositories",
            ));
        }
        let v = self.link.call(
            "host.create_repo",
            json!({"owner": req.owner, "name": req.name, "private": req.private,
                   "description": req.description}),
        )?;
        Ok(CreatedRepo {
            clone_url: text(&v, "clone_url"),
            ssh_url: text(&v, "ssh_url"),
            web_url: text(&v, "web_url"),
            default_branch: v["default_branch"].as_str().unwrap_or("main").to_string(),
        })
    }
    fn whoami(&self) -> Result<Account, ApiError> {
        if !self.capabilities().create_repo {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                "this host cannot say whose token it is",
            ));
        }
        let v = self.link.call("host.whoami", json!({}))?;
        Ok(Account {
            login: text(&v, "login"),
            scopes: v["scopes"].as_array().map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(String::from))
                    .collect()
            }),
        })
    }
    fn open_pr(&self, base: &str, head: &str, title: &str, body: &str) -> Result<PrRef, ApiError> {
        let v = self.link.call(
            "host.open_pr",
            json!({"base": base, "head": head, "title": title, "body": body}),
        )?;
        Ok(PrRef {
            number: v["number"]
                .as_u64()
                .ok_or_else(|| bad("host.open_pr", "`number` must be a whole number"))?,
            url: text(&v, "url"),
        })
    }
    fn pr_status(&self, number: u64) -> Result<PrStatus, ApiError> {
        let v = self
            .link
            .call("host.pr_status", json!({"number": number}))?;
        let state = match v["state"].as_str() {
            Some("open") => PrState::Open,
            Some("merged") => PrState::Merged,
            Some("closed") => PrState::Closed,
            _ => return Err(bad("host.pr_status", "`state` is open, merged or closed")),
        };
        let checks = match v["checks"].as_str() {
            Some("pending") | None => Checks::Pending,
            Some("green") => Checks::Green,
            Some("red") => Checks::Red,
            _ => return Err(bad("host.pr_status", "`checks` is pending, green or red")),
        };
        let review = match v["review"].as_str() {
            Some("satisfied") | None => Review::Satisfied,
            Some("required") => Review::Required,
            Some("changes_requested") => Review::ChangesRequested,
            _ => {
                return Err(bad(
                    "host.pr_status",
                    "`review` is satisfied, required or changes_requested",
                ))
            }
        };
        Ok(PrStatus {
            state,
            checks,
            failed: strings(&v, "failed"),
            review,
            head: text(&v, "head"),
            counts: None,
            jobs: vec![],
        })
    }
    fn merge_pr(&self, number: u64, sha: &str) -> Result<(), ApiError> {
        self.link
            .call("host.merge_pr", json!({"number": number, "sha": sha}))
            .map(|_| ())
    }
    fn enqueue(&self, number: u64) -> Result<(), ApiError> {
        self.link
            .call("host.enqueue", json!({"number": number}))
            .map(|_| ())
    }
    fn close_pr(&self, number: u64) -> Result<(), ApiError> {
        self.link
            .call("host.close_pr", json!({"number": number}))
            .map(|_| ())
    }
}

// ---- CI ----------------------------------------------------------------------------

pub struct PluginCi {
    link: Link,
    name: &'static str,
}

impl PluginCi {
    /// `plugin` is the manifest's name; `adapter` is the name after `adapter:ci:`.
    pub fn new(
        launch: Launch,
        plugin: &str,
        protocol: u32,
        adapter: &str,
        timeout: Duration,
    ) -> PluginCi {
        PluginCi {
            link: Link::new(
                launch,
                plugin,
                protocol,
                &format!("adapter:ci:{adapter}"),
                timeout,
            ),
            name: leak(format!("plugin:{adapter}")),
        }
    }
}

impl BuildSystemAdapter for PluginCi {
    fn name(&self) -> &'static str {
        self.name
    }
    fn capabilities(&self) -> BuildCaps {
        match self.link.call("ci.capabilities", json!({})) {
            Ok(v) => BuildCaps {
                arbitrary_ref: flag(&v, "arbitrary_ref"),
                per_job_results: flag(&v, "per_job_results"),
            },
            Err(_) => BuildCaps::default(),
        }
    }
    fn trigger(&self, git_ref: &str, sha: &str) -> Result<String, ApiError> {
        let v = self
            .link
            .call("ci.trigger", json!({"ref": git_ref, "sha": sha}))?;
        v["run"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| bad("ci.trigger", "`run` must be a string"))
    }
    fn status(&self, run: &str) -> Result<CiState, ApiError> {
        let v = self.link.call("ci.status", json!({"run": run}))?;
        match v["state"].as_str() {
            Some("pending") => Ok(CiState::Pending),
            Some("green") => Ok(CiState::Green),
            Some("red") => Ok(CiState::Red {
                failed: strings(&v, "failed"),
                summary: text(&v, "summary"),
                jobs: vec![],
            }),
            _ => Err(bad("ci.status", "`state` is pending, green or red")),
        }
    }
    fn doctor(&self, repo: &Path) -> Vec<Problem> {
        match self
            .link
            .call("ci.doctor", json!({"repo": repo.to_string_lossy()}))
        {
            Ok(v) => strings(&v, "problems").into_iter().map(Problem).collect(),
            Err(e) => vec![Problem(format!("the plugin could not be asked: {e}"))],
        }
    }
}

// ---- release -----------------------------------------------------------------------

/// A release provider that is a plugin (`adapter:release:<name>`, task 1687).
pub struct PluginRelease {
    link: Link,
    name: &'static str,
}

impl PluginRelease {
    pub fn new(
        launch: Launch,
        plugin: &str,
        protocol: u32,
        adapter: &str,
        timeout: Duration,
    ) -> PluginRelease {
        PluginRelease {
            link: Link::new(
                launch,
                plugin,
                protocol,
                &format!("adapter:release:{adapter}"),
                timeout,
            ),
            name: leak(format!("plugin:{adapter}")),
        }
    }

    fn run_ref(v: &Value, what: &str) -> Result<RunRef, ApiError> {
        v["run"]
            .as_str()
            .map(|s| RunRef(s.to_string()))
            .ok_or_else(|| bad(what, "`run` must be a string"))
    }

    fn opt_run(v: &Value) -> Option<RunRef> {
        v["run"].as_str().map(|s| RunRef(s.to_string()))
    }
}

fn run_state(v: &Value, what: &str) -> Result<RunState, ApiError> {
    match v.as_str() {
        Some("pending") => Ok(RunState::Pending),
        Some("running") => Ok(RunState::Running),
        Some("succeeded") => Ok(RunState::Succeeded),
        Some("failed") => Ok(RunState::Failed),
        Some("cancelled") => Ok(RunState::Cancelled),
        _ => Err(bad(
            what,
            "a state is pending, running, succeeded, failed or cancelled",
        )),
    }
}

fn named_states(v: &Value, k: &str, what: &str) -> Result<Vec<(String, RunState)>, ApiError> {
    v[k].as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|x| Ok((text(x, "name"), run_state(&x["state"], what)?)))
        .collect()
}

impl ReleaseProvider for PluginRelease {
    fn name(&self) -> &'static str {
        self.name
    }
    fn create_draft(&self, r: &ReleaseRef) -> Result<Draft, ApiError> {
        let v = self.link.call("release.create_draft", release_args(r))?;
        Ok(Draft {
            tag: r.tag.clone(),
            id: v["id"].as_u64(),
            created: v["created"].as_bool().unwrap_or(true),
        })
    }
    fn plan(&self, r: &ReleaseRef) -> Result<Plan, ApiError> {
        let v = self.link.call("release.plan", release_args(r))?;
        Ok(Plan {
            would_run: strings(&v, "would_run"),
            missing: strings(&v, "missing"),
        })
    }
    fn start(&self, r: &ReleaseRef) -> Result<RunRef, ApiError> {
        let v = self.link.call("release.start", release_args(r))?;
        Self::run_ref(&v, "release.start")
    }
    fn locate(&self, tag: &str, sha: &str) -> Result<Option<RunRef>, ApiError> {
        let v = self
            .link
            .call("release.locate", json!({"tag": tag, "sha": sha}))?;
        Ok(Self::opt_run(&v))
    }
    fn poll(&self, run: &RunRef) -> Result<RunSnapshot, ApiError> {
        let v = self.link.call("release.poll", json!({"run": run.0}))?;
        let w = "release.poll";
        Ok(RunSnapshot {
            state: run_state(&v["state"], w)?,
            steps: named_states(&v, "steps", w)?
                .into_iter()
                .map(|(name, state)| StepState { name, state })
                .collect(),
            jobs: named_states(&v, "jobs", w)?
                .into_iter()
                .map(|(name, state)| JobState { name, state })
                .collect(),
            log_tail: v["log_tail"].as_str().map(String::from),
            warnings: v["warnings"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| w.as_str().map(String::from))
                .collect(),
        })
    }
    fn artifacts(&self, run: &RunRef) -> Result<Vec<Artifact>, ApiError> {
        let v = self.link.call("release.artifacts", json!({"run": run.0}))?;
        Ok(v["artifacts"]
            .as_array()
            .map(|a| a.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|x| Artifact {
                name: text(x, "name"),
                url: text(x, "url"),
                size: x["size"].as_u64().unwrap_or(0),
                sha256: x["sha256"].as_str().map(String::from),
            })
            .collect())
    }
    fn outcome(&self, run: &RunRef) -> Result<RunEvidence, ApiError> {
        let w = "release.outcome";
        let v = self.link.call(w, json!({"run": run.0}))?;
        let end = match v["run"].as_str() {
            Some("running") => RunEnd::Running,
            Some("succeeded") => RunEnd::Succeeded,
            Some("failed") => RunEnd::Failed,
            Some("cancelled") => RunEnd::Cancelled,
            Some("unseen") => RunEnd::Unseen,
            _ => {
                return Err(bad(
                    w,
                    "`run` is running, succeeded, failed, cancelled or unseen",
                ))
            }
        };
        let mut destinations = vec![];
        for d in v["destinations"]
            .as_array()
            .map(|a| a.as_slice())
            .unwrap_or_default()
        {
            let state =
                match d["state"].as_str() {
                    Some("not-attempted") => DestinationState::NotAttempted,
                    Some("confirmed") => DestinationState::Confirmed,
                    Some("unconfirmed") => DestinationState::Unconfirmed,
                    Some("failed") => DestinationState::Failed,
                    _ => return Err(bad(
                        w,
                        "a destination state is not-attempted, confirmed, unconfirmed or failed",
                    )),
                };
            destinations.push(Destination {
                name: text(d, "name"),
                state,
            });
        }
        Ok(RunEvidence {
            run: end,
            upload_started: flag(&v, "upload_started"),
            destinations,
            draft_complete: flag(&v, "draft_complete"),
        })
    }
    fn rerun_failed(&self, run: &RunRef) -> Result<RunRef, ApiError> {
        let v = self
            .link
            .call("release.rerun_failed", json!({"run": run.0}))?;
        Self::run_ref(&v, "release.rerun_failed")
    }
    fn cancel(&self, run: &RunRef) -> Result<bool, ApiError> {
        let v = self.link.call("release.cancel", json!({"run": run.0}))?;
        Ok(flag(&v, "cancelled"))
    }
    fn resume(&self, tag: &str) -> Result<Option<RunRef>, ApiError> {
        let v = self.link.call("release.resume", json!({"tag": tag}))?;
        Ok(Self::opt_run(&v))
    }
    fn visibility(&self, tag: &str) -> Result<Visibility, ApiError> {
        let v = self.link.call("release.visibility", json!({"tag": tag}))?;
        match v["visibility"].as_str() {
            Some("draft") => Ok(Visibility::Draft),
            Some("published") => Ok(Visibility::Published),
            Some("missing") => Ok(Visibility::Missing),
            _ => Err(bad(
                "release.visibility",
                "`visibility` is draft, published or missing",
            )),
        }
    }
    fn delete_draft(&self, tag: &str, by: DeleteBy) -> Result<(), ApiError> {
        let by = match by {
            DeleteBy::Owner => "owner",
            DeleteBy::RunnerFailedBeforeUpload => "runner-failed-before-upload",
            DeleteBy::RunnerNeverStarted => "runner-never-started",
        };
        self.link
            .call("release.delete_draft", json!({"tag": tag, "by": by}))
            .map(|_| ())
    }
}

fn release_args(r: &ReleaseRef) -> Value {
    json!({"version": r.version, "build": r.build, "sha": r.sha, "tag": r.tag})
}
