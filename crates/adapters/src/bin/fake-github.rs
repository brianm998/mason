// SPDX-License-Identifier: GPL-3.0-or-later

//! A stand-in for GitHub's REST API, for exit tests (no network beyond loopback).
//!
//! `fake-github DIR PORT-FILE` serves `127.0.0.1` on a free port, writes the port
//! to PORT-FILE, and answers from files in DIR, which a test edits between polls:
//!
//! - `issues.json`: the array `GET /repos/o/r/issues` returns, in GitHub's shape. It is filtered
//!   by `state` and `since` and cut into pages by `per_page` and `page`, with a `Link` header.
//!   The ETag is a hash of the file, so editing it changes the ETag.
//! - `deps.json`: `{"102": [101]}`, the issues each issue is blocked by, answered
//!   at `GET /repos/o/r/issues/N/dependencies/blocked_by`. Editing it does not
//!   change the listing's ETag (a dependency edit may not touch it on GitHub).
//!
//! - `listing-status`: when present, an HTTP status code (e.g. `404`) the issue listing
//!   answers with instead of the issues, to show a stopped poll.
//!
//! - `user.json` and `account-issues.json`: when present, what `GET /user` and the
//!   account-wide `GET /issues` (with an ETag) answer with.
//!
//! - `runs.json`: the array of workflow runs on the base branch, in GitHub's shape, answered at
//!   `GET /repos/o/r/actions/runs`.
//! - `jobs-N.json`: the array of jobs of run N, answered at `.../actions/runs/N/jobs`.
//! - `log-N.txt`: the log of job N, answered at `.../actions/jobs/N/logs`.
//!
//! - `wf-runs.json`: the array of runs of a workflow file (finished or not), answered at
//!   `GET .../actions/workflows/F/runs`.
//! - `POST .../actions/workflows/F/dispatches` appends its body to `dispatch.log` and, if
//!   `dispatch-run.json` exists, moves that run (an object) to the front of `wf-runs.json`.
//!   With `origin-path`, the commit the dispatched ref points at is appended to
//!   `dispatch-refs.log`, and a `"$REF"` head_sha in that run is replaced by it.
//! - `POST .../actions/runs/N/rerun-failed-jobs` appends `N` to `rerun.log`, makes
//!   `jobs-N-2.json` (if present) the jobs of run N and sets its `run_attempt` to 2.
//!
//! Remote runs (#697), when `run-artifact.zip` exists in DIR: `GET .../actions/runs?head_sha=SHA`
//! answers with one completed, successful run (id 9001, or one per commit when `run-artifact-red.zip` exists: its runs whose commit holds a file `red.marker` get that zip instead) whose branch is the `mason/run/**` ref of
//! the bare repository named in `origin-path` that points at SHA (none: no run). Its jobs, its
//! artifact list, the run itself (`GET .../actions/runs/N`) and the artifact's zip (the file's
//! bytes) are answered, and
//! `POST .../actions/runs/9001/cancel` is appended to `cancel.log`. While a file `run-hold`
//! exists in DIR the run and its job are `queued`, not completed. While a file `run-running`
//! exists and its text is part of the run's branch, the run is `in_progress` and its job runs
//! step 4 of 7 (`cargo test`): a test edits the text to let one run finish and keep another out.
//!
//! CI files (task 1466):
//! - `run-N.json`: run N, answered at `GET .../actions/runs/N`.
//! - `artifacts-N.json`: the artifacts of run N (`{"id", "name", "size_in_bytes", "expired"}`),
//!   answered at `.../actions/runs/N/artifacts`; the zip of artifact ID is the file
//!   `artifact-ID.zip`, answered at `.../actions/artifacts/ID/zip`.
//! - `ci-red.json` (`{"marker": PATH, "red": N, "green": M}`): `GET .../actions/runs?head_sha=SHA`
//!   answers one completed run of workflow `CI`: run N, failed, when SHA (in the bare repository
//!   named in `origin-path`) holds PATH, else run M, green. Its jobs are `jobs-N.json`.
//!
//! - `ci-runs.json` (an array of runs): `GET .../actions/runs?head_sha=SHA` answers with them, as
//!   they stand (a run's `head_branch` of `@ci` becomes the `mason/ci/**` branch of the bare
//!   repository in `origin-path` that points at SHA), so a test edits the file to let a workflow
//!   show up or finish. Their jobs are `jobs-N.json`; a job's `workflow_id`/`path` come from the run.
//!   `POST .../actions/runs/N/cancel` of one of them ends it: the run and every job of it with
//!   no conclusion become `cancelled`. While `jobs-N-next.json` exists, the next read of run N's
//!   jobs is answered from `jobs-N.json` and then the file takes its place (a job that ends
//!   between two reads).
//!
//! - `runs-floor-fault`: `drop:N` (or `drop:*`) closes the connection without an answer for the
//!   next N reads of a ref's runs (`GET .../actions/runs?branch=B`), so curl says "Empty reply
//!   from server"; `status:CODE` answers them with that HTTP status; `ratelimit:N` (or
//!   `ratelimit:*`) answers the next N with GitHub's rate limit (403, `retry-after: 1`).
//!
//! A comment is appended to `comments.log`; closing an issue (`PATCH`) marks it
//! closed in `issues.json`. Every request is appended to `requests.log`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

fn read_json(p: &Path, empty: Value) -> Value {
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(empty)
}

fn hash(s: &str) -> String {
    // FNV-1a: enough to tell two contents apart.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("\"{h:016x}\"")
}

fn append(p: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn reply_bytes(out: &mut impl Write, bytes: &[u8]) {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/zip\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = out.write_all(head.as_bytes());
    let _ = out.write_all(bytes);
}

/// The id of the run for `sha`. 9001 for every run, unless `run-artifact-red.zip` exists in DIR:
/// then each pushed commit has a run of its own (so that runs side by side are told apart), and
/// the sha is written to `run-<id>.sha` for the artifact to be chosen by.
fn run_id(dir: &Path, sha: &str) -> u64 {
    if !dir.join("run-artifact-red.zip").exists() {
        return 9001;
    }
    let n = 100_000 + u64::from_str_radix(sha.get(..5).unwrap_or("0"), 16).unwrap_or(0);
    let _ = std::fs::write(dir.join(format!("run-{n}.sha")), sha);
    n
}

/// Is `n` a run of this fake: 9001, or one made by [`run_id`]?
fn is_run(dir: &Path, n: &str) -> bool {
    n == "9001" || dir.join(format!("run-{n}.sha")).exists()
}

/// The artifact of run `n`: `run-artifact-red.zip` for a run whose commit holds a file named
/// `red.marker`, else `run-artifact.zip`.
fn artifact_for(dir: &Path, n: &str) -> Option<Vec<u8>> {
    let red = std::fs::read_to_string(dir.join(format!("run-{n}.sha")))
        .ok()
        .zip(std::fs::read_to_string(dir.join("origin-path")).ok())
        .is_some_and(|(sha, bare)| {
            std::process::Command::new("git")
                .args(["cat-file", "-e", &format!("{}:red.marker", sha.trim())])
                .current_dir(bare.trim())
                .output()
                .is_ok_and(|o| o.status.success())
        });
    let file = if red {
        "run-artifact-red.zip"
    } else {
        "run-artifact.zip"
    };
    std::fs::read(dir.join(file)).ok()
}

/// End run `n` of `ci-runs.json`, if it is there, as a cancel does on GitHub.
fn cancel_listed(dir: &Path, n: &str) {
    let path = dir.join("ci-runs.json");
    let mut runs = read_json(&path, json!([]));
    let Some(run) = runs
        .as_array_mut()
        .and_then(|a| a.iter_mut().find(|r| r["id"].as_u64() == n.parse().ok()))
    else {
        return;
    };
    run["status"] = json!("completed");
    run["conclusion"] = json!("cancelled");
    let _ = std::fs::write(&path, runs.to_string());
    let path = dir.join(format!("jobs-{n}.json"));
    let mut jobs = read_json(&path, json!([]));
    for j in jobs.as_array_mut().into_iter().flatten() {
        if j["conclusion"].is_null() {
            j["status"] = json!("completed");
            j["conclusion"] = json!("cancelled");
        }
    }
    let _ = std::fs::write(&path, jobs.to_string());
}

/// Is the run on `branch` held in progress by `run-running` (its text is part of the branch)?
fn running(dir: &Path, branch: Option<&str>) -> bool {
    let Ok(t) = std::fs::read_to_string(dir.join("run-running")) else {
        return false;
    };
    let t = t.trim();
    !t.is_empty() && branch.is_some_and(|b| b.contains(t))
}

/// The branch of run `n` (one made by [`run_id`]).
fn branch_of_run(dir: &Path, n: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(format!("run-{n}.sha")))
        .ok()
        .and_then(|sha| run_branch(dir, sha.trim()))
}

/// Does commit `sha` of the repository in `origin-path` hold `path`?
fn commit_holds(dir: &Path, sha: &str, path: &str) -> bool {
    std::fs::read_to_string(dir.join("origin-path")).is_ok_and(|bare| {
        std::process::Command::new("git")
            .args(["cat-file", "-e", &format!("{sha}:{path}")])
            .current_dir(bare.trim())
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// The `mason/run/**` branch of the repository in `origin-path` that points at `sha`.
fn run_branch(dir: &Path, sha: &str) -> Option<String> {
    branch_at(dir, sha, "refs/heads/mason/run")
}

/// The branch under `prefix` of the repository in `origin-path` that points at `sha`.
fn branch_at(dir: &Path, sha: &str, prefix: &str) -> Option<String> {
    let bare = std::fs::read_to_string(dir.join("origin-path")).ok()?;
    let o = std::process::Command::new("git")
        .args([
            "for-each-ref",
            "--format=%(refname:short)",
            "--points-at",
            sha,
        ])
        .arg(prefix)
        .current_dir(bare.trim())
        .output()
        .ok()?;
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .next()
        .map(String::from)
}

fn reply(out: &mut impl Write, status: &str, headers: &[(&str, String)], body: &str) {
    let mut r = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        r.push_str(&format!("{k}: {v}\r\n"));
    }
    r.push_str("\r\n");
    r.push_str(body);
    let _ = out.write_all(r.as_bytes());
}

enum Fault {
    Drop,
    Status(u16),
    RateLimit,
}

/// What `runs-floor-fault` makes of this read; a counted drop uses itself up.
fn fault(dir: &Path) -> Option<Fault> {
    let file = dir.join("runs-floor-fault");
    let text = std::fs::read_to_string(&file).ok()?;
    let text = text.trim();
    if let Some(c) = text.strip_prefix("status:") {
        return c.parse().ok().map(Fault::Status);
    }
    let (kind, count) = text.split_once(':')?;
    let met = match kind {
        "drop" => Fault::Drop,
        "ratelimit" => Fault::RateLimit,
        _ => return None,
    };
    if count != "*" {
        let n: u32 = count.parse().ok()?;
        if n == 0 {
            return None;
        }
        let _ = std::fs::write(&file, format!("{kind}:{}", n - 1));
    }
    Some(met)
}

fn serve(dir: &Path, stream: std::net::TcpStream) {
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or("").to_string(),
        parts.next().unwrap_or("").to_string(),
    );
    let (mut len, mut inm, mut host) = (0usize, None, String::from("127.0.0.1"));
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            match k.to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().unwrap_or(0),
                "if-none-match" => inm = Some(v.trim().to_string()),
                "host" => host = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; len];
    let _ = reader.read_exact(&mut body);
    let body = String::from_utf8_lossy(&body).to_string();
    append(&dir.join("requests.log"), &format!("{method} {target}"));
    let path = target.split('?').next().unwrap_or("");
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    let mut out = &stream;
    let issues_path = dir.join("issues.json");
    match (method.as_str(), segs.as_slice()) {
        ("GET", ["repos", _, _, "issues"]) => {
            if let Some(code) = std::fs::read_to_string(dir.join("listing-status"))
                .ok()
                .and_then(|t| t.trim().parse::<u16>().ok())
            {
                let status = match code {
                    404 => "404 Not Found".to_string(),
                    401 => "401 Unauthorized".to_string(),
                    c => format!("{c} Error"),
                };
                return reply(&mut out, &status, &[], "{\"message\":\"recorded error\"}");
            }
            // `state` (open, closed or all), `since` (an item without `updated_at` always
            // counts), `per_page` and `page`; a `Link: rel="next"` while more pages follow.
            let query = target.split_once('?').map_or("", |(_, q)| q);
            let arg = |k: &str| {
                query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
                    .map(String::from)
            };
            let state = arg("state").unwrap_or_else(|| "all".into());
            let since = arg("since");
            let per: usize = arg("per_page").and_then(|v| v.parse().ok()).unwrap_or(30);
            let page: usize = arg("page").and_then(|v| v.parse().ok()).unwrap_or(1).max(1);
            let all = read_json(&issues_path, json!([]));
            let picked: Vec<Value> = all
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|i| state == "all" || i["state"].as_str() == Some(state.as_str()))
                .filter(|i| match (&since, i["updated_at"].as_str()) {
                    (Some(s), Some(u)) => u >= s.as_str(),
                    _ => true,
                })
                .collect();
            let total = picked.len();
            let slice: Vec<Value> = picked
                .into_iter()
                .skip((page - 1) * per)
                .take(per)
                .collect();
            let text = Value::Array(slice).to_string();
            let etag = hash(&text);
            let mut headers = vec![("ETag", etag.clone())];
            if page * per < total {
                headers.push(("Link", "<http://fake/next>; rel=\"next\"".to_string()));
            }
            if inm.as_deref() == Some(etag.as_str()) {
                return reply(&mut out, "304 Not Modified", &headers[..1], "");
            }
            reply(&mut out, "200 OK", &headers, &text);
        }
        ("GET", ["user"]) if dir.join("user.json").exists() => {
            let text = std::fs::read_to_string(dir.join("user.json")).unwrap_or_default();
            reply(&mut out, "200 OK", &[], &text);
        }
        ("GET", ["issues"]) if dir.join("account-issues.json").exists() => {
            let file = dir.join("account-issues.json");
            let text = std::fs::read_to_string(file).unwrap_or_default();
            let headers = [("ETag", hash(&text))];
            if inm.as_deref() == Some(headers[0].1.as_str()) {
                return reply(&mut out, "304 Not Modified", &headers, "");
            }
            reply(&mut out, "200 OK", &headers, &text);
        }
        ("GET", ["repos", owner, repo, "issues", n, "dependencies", "blocked_by"]) => {
            let deps = read_json(&dir.join("deps.json"), json!({}));
            let issues = read_json(&issues_path, json!([]));
            let list: Vec<Value> = deps[*n]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .map(|b| {
                    let state = issues
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|i| i["number"] == b)
                        .map_or("open", |i| i["state"].as_str().unwrap_or("open"));
                    json!({"number": b, "state": state,
                           "repository_url": format!("https://api.github.com/repos/{owner}/{repo}")})
                })
                .collect();
            reply(&mut out, "200 OK", &[], &Value::Array(list).to_string());
        }
        ("POST", ["repos", _, _, "issues", n, "comments"]) => {
            append(&dir.join("comments.log"), &format!("#{n}: {body}"));
            reply(&mut out, "201 Created", &[], "{}");
        }
        ("PATCH", ["repos", _, _, "issues", n]) => {
            let mut issues = read_json(&issues_path, json!([]));
            if let Some(i) = issues.as_array_mut().and_then(|a| {
                a.iter_mut()
                    .find(|i| i["number"].as_u64() == n.parse().ok())
            }) {
                i["state"] = json!("closed");
            }
            let _ = std::fs::write(&issues_path, issues.to_string());
            reply(&mut out, "200 OK", &[], "{}");
        }
        // `runs-floor-fault`: `drop:N` closes the connection without an answer for the next N
        // reads of a ref's runs (`drop:*`: every one), `status:CODE` answers them with CODE,
        // `ratelimit:N` answers the next N as a used-up API quota.
        ("GET", ["repos", _, _, "actions", "runs"])
            if target.contains("branch=") && dir.join("runs-floor-fault").exists() =>
        {
            match fault(dir) {
                Some(Fault::Drop) => {}
                Some(Fault::Status(c)) => reply(
                    &mut out,
                    &format!("{c} Error"),
                    &[],
                    "{\"message\":\"recorded error\"}",
                ),
                Some(Fault::RateLimit) => reply(
                    &mut out,
                    "403 Forbidden",
                    &[
                        ("retry-after", "1".to_string()),
                        ("x-ratelimit-remaining", "0".to_string()),
                    ],
                    "{\"message\":\"API rate limit exceeded\"}",
                ),
                None => reply(&mut out, "200 OK", &[], "{\"workflow_runs\":[]}"),
            }
        }
        ("GET", ["repos", _, _, "actions", "runs"])
            if target.contains("head_sha=") && dir.join("ci-runs.json").exists() =>
        {
            let sha = target
                .split("head_sha=")
                .nth(1)
                .and_then(|r| r.split('&').next())
                .unwrap_or("");
            let branch = branch_at(dir, sha, "refs/heads/mason/ci");
            let mut runs = read_json(&dir.join("ci-runs.json"), json!([]));
            for r in runs.as_array_mut().into_iter().flatten() {
                if r["head_branch"] == "@ci" {
                    r["head_branch"] = json!(branch);
                }
                r["head_sha"] = json!(sha);
            }
            let n = runs.as_array().map_or(0, Vec::len);
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": n, "workflow_runs": runs}).to_string(),
            );
        }
        ("GET", ["repos", _, _, "actions", "runs"])
            if target.contains("head_sha=") && dir.join("ci-red.json").exists() =>
        {
            let sha = target
                .split("head_sha=")
                .nth(1)
                .and_then(|r| r.split('&').next())
                .unwrap_or("");
            let cfg = read_json(&dir.join("ci-red.json"), json!({}));
            let red = commit_holds(dir, sha, cfg["marker"].as_str().unwrap_or_default());
            let id = cfg[if red { "red" } else { "green" }].as_u64().unwrap_or(0);
            let run = json!({"id": id, "name": "CI", "status": "completed",
                "head_branch": branch_at(dir, sha, "refs/heads/mason/ci"),
                "conclusion": if red { "failure" } else { "success" }, "head_sha": sha,
                "event": "push", "html_url": format!("https://github.com/o/r/actions/runs/{id}"),
                "created_at": "2026-11-29T10:00:00Z"});
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": 1, "workflow_runs": [run]}).to_string(),
            );
        }
        ("GET", ["repos", _, _, "actions", "runs", n])
            if dir.join(format!("run-{n}.json")).exists() =>
        {
            let run = read_json(&dir.join(format!("run-{n}.json")), json!({}));
            reply(&mut out, "200 OK", &[], &run.to_string());
        }
        ("GET", ["repos", _, _, "actions", "runs", n, "artifacts"])
            if dir.join(format!("artifacts-{n}.json")).exists() =>
        {
            let mut list = read_json(&dir.join(format!("artifacts-{n}.json")), json!([]));
            // The reader downloads from `archive_download_url`, as GitHub lists it: fill it in
            // for an entry the file gives only an id.
            if let Some(a) = list.as_array_mut() {
                for e in a.iter_mut() {
                    if e.get("archive_download_url").is_none() {
                        let id = e["id"].as_u64().unwrap_or(0);
                        e["archive_download_url"] = json!(format!(
                            "http://{host}/repos/o/r/actions/artifacts/{id}/zip"
                        ));
                    }
                }
            }
            let c = list.as_array().map_or(0, Vec::len);
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": c, "artifacts": list}).to_string(),
            );
        }
        ("GET", ["repos", _, _, "actions", "artifacts", n, "zip"])
            if dir.join(format!("artifact-{n}.zip")).exists() =>
        {
            match std::fs::read(dir.join(format!("artifact-{n}.zip"))) {
                Ok(b) => reply_bytes(&mut out, &b),
                Err(_) => reply(&mut out, "410 Gone", &[], "{\"message\":\"Gone\"}"),
            }
        }
        ("GET", ["repos", _, _, "actions", "runs"])
            if target.contains("head_sha=") && dir.join("run-artifact.zip").exists() =>
        {
            let sha = target
                .split("head_sha=")
                .nth(1)
                .and_then(|r| r.split('&').next())
                .unwrap_or("");
            // While `run-hold` exists in DIR the run is still queued (#700).
            let held = dir.join("run-hold").exists();
            let (status, conclusion) = if held {
                ("queued", Value::Null)
            } else {
                ("completed", json!("success"))
            };
            let runs: Vec<Value> = run_branch(dir, sha)
                .map(|branch| {
                    let id = run_id(dir, sha);
                    let (status, conclusion) = if !held && running(dir, Some(&branch)) {
                        ("in_progress", Value::Null)
                    } else {
                        (status, conclusion.clone())
                    };
                    json!({"id": id, "status": status, "conclusion": conclusion,
                           "head_branch": branch, "event": "push",
                           "html_url": format!("https://github.com/o/r/actions/runs/{id}"),
                           "created_at": "2026-11-20T10:00:00Z"})
                })
                .into_iter()
                .collect();
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": runs.len(), "workflow_runs": runs}).to_string(),
            );
        }
        // One run, as the remote executor polls it once it knows the id (`run_changed`).
        ("GET", ["repos", _, _, "actions", "runs", n])
            if is_run(dir, n) && dir.join("run-artifact.zip").exists() =>
        {
            let held = dir.join("run-hold").exists();
            let (status, conclusion) = if held {
                ("queued", Value::Null)
            } else {
                ("completed", json!("success"))
            };
            let branch = branch_of_run(dir, n);
            let (status, conclusion) = if !held && running(dir, branch.as_deref()) {
                ("in_progress", Value::Null)
            } else {
                (status, conclusion)
            };
            let id = n.parse::<u64>().unwrap_or(9001);
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"id": id, "status": status, "conclusion": conclusion,
                        "head_branch": branch, "event": "push",
                        "html_url": format!("https://github.com/o/r/actions/runs/{id}"),
                        "created_at": "2026-11-20T10:00:00Z"})
                .to_string(),
            );
        }
        ("GET", ["repos", _, _, "actions", "runs", n, "artifacts"]) if is_run(dir, n) => {
            let url = format!("http://{host}/repos/o/r/actions/artifacts/{n}/zip");
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": 1, "artifacts": [{"id": n.parse::<u64>().unwrap_or(1), "name": "mason-run",
                    "expired": false, "archive_download_url": url}]})
                .to_string(),
            );
        }
        ("GET", ["repos", _, _, "actions", "artifacts", n, "zip"]) => {
            let bytes = if *n == "1" {
                std::fs::read(dir.join("run-artifact.zip")).ok()
            } else {
                artifact_for(dir, n)
            };
            match bytes {
                Some(b) => reply_bytes(&mut out, &b),
                None => reply(
                    &mut out,
                    "404 Not Found",
                    &[],
                    "{\"message\":\"Not Found\"}",
                ),
            }
        }
        ("POST", ["repos", _, _, "actions", "runs", n, "cancel"]) => {
            append(&dir.join("cancel.log"), n);
            cancel_listed(dir, n);
            reply(&mut out, "202 Accepted", &[], "{}");
        }
        ("GET", ["repos", _, _, "actions", "runs"]) => {
            let runs = read_json(&dir.join("runs.json"), json!([]));
            let n = runs.as_array().map_or(0, Vec::len);
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": n, "workflow_runs": runs}).to_string(),
            );
        }
        ("GET", ["repos", _, _, "actions", "workflows", _, "runs"]) => {
            let runs = read_json(&dir.join("wf-runs.json"), json!([]));
            let n = runs.as_array().map_or(0, Vec::len);
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": n, "workflow_runs": runs}).to_string(),
            );
        }
        ("POST", ["repos", _, _, "actions", "workflows", _, "dispatches"]) => {
            append(&dir.join("dispatch.log"), &body);
            let at = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|b| b["ref"].as_str().map(String::from))
                .zip(std::fs::read_to_string(dir.join("origin-path")).ok())
                .and_then(|(r, bare)| {
                    let o = std::process::Command::new("git")
                        .args(["rev-parse", &format!("refs/heads/{r}")])
                        .current_dir(bare.trim())
                        .output()
                        .ok()?;
                    o.status
                        .success()
                        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
                });
            if let Some(sha) = &at {
                append(&dir.join("dispatch-refs.log"), sha);
            }
            let new = dir.join("dispatch-run.json");
            if let Some(run) = std::fs::read_to_string(&new)
                .ok()
                .map(|t| t.replace("$REF", at.as_deref().unwrap_or_default()))
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            {
                let mut runs = read_json(&dir.join("wf-runs.json"), json!([]));
                if let Some(a) = runs.as_array_mut() {
                    a.insert(0, run);
                }
                let _ = std::fs::write(dir.join("wf-runs.json"), runs.to_string());
                let _ = std::fs::remove_file(&new);
            }
            reply(&mut out, "204 No Content", &[], "");
        }
        ("POST", ["repos", _, _, "actions", "runs", n, "rerun-failed-jobs"]) => {
            append(&dir.join("rerun.log"), n);
            if let Ok(t) = std::fs::read_to_string(dir.join(format!("jobs-{n}-2.json"))) {
                let _ = std::fs::write(dir.join(format!("jobs-{n}.json")), t);
            }
            let mut runs = read_json(&dir.join("wf-runs.json"), json!([]));
            if let Some(r) = runs
                .as_array_mut()
                .and_then(|a| a.iter_mut().find(|r| r["id"].as_u64() == n.parse().ok()))
            {
                r["run_attempt"] = json!(2);
            }
            let _ = std::fs::write(dir.join("wf-runs.json"), runs.to_string());
            reply(&mut out, "201 Created", &[], "{}");
        }
        ("GET", ["repos", _, _, "actions", "runs", n, "jobs"]) => {
            let mut jobs = read_json(&dir.join(format!("jobs-{n}.json")), json!([]));
            if is_run(dir, n) && jobs.as_array().is_some_and(Vec::is_empty) {
                // A held run's job has no runner yet.
                jobs = if dir.join("run-hold").exists() {
                    json!([{"name": "run", "status": "queued", "started_at": null}])
                } else if running(dir, branch_of_run(dir, n).as_deref()) {
                    let steps: Vec<Value> = [
                        "Set up job",
                        "Check out",
                        "Restore cache",
                        "cargo test",
                        "Upload",
                        "Save cache",
                        "Complete job",
                    ]
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        let status = match i {
                            0..=2 => "completed",
                            3 => "in_progress",
                            _ => "queued",
                        };
                        json!({"name": name, "status": status, "number": i + 1})
                    })
                    .collect();
                    json!([{"name": "run", "status": "in_progress",
                            "started_at": "2026-11-20T10:00:06Z", "steps": steps}])
                } else {
                    json!([{"name": "run", "status": "completed",
                            "started_at": "2026-11-20T10:00:06Z"}])
                };
            }
            let _ = std::fs::rename(
                dir.join(format!("jobs-{n}-next.json")),
                dir.join(format!("jobs-{n}.json")),
            );
            let c = jobs.as_array().map_or(0, Vec::len);
            reply(
                &mut out,
                "200 OK",
                &[],
                &json!({"total_count": c, "jobs": jobs}).to_string(),
            );
        }
        ("GET", ["repos", _, _, "actions", "jobs", n, "logs"]) => {
            match std::fs::read_to_string(dir.join(format!("log-{n}.txt"))) {
                Ok(t) => reply(&mut out, "200 OK", &[], &t),
                Err(_) => reply(
                    &mut out,
                    "404 Not Found",
                    &[],
                    "{\"message\":\"Not Found\"}",
                ),
            }
        }
        _ => reply(
            &mut out,
            "404 Not Found",
            &[],
            "{\"message\":\"Not Found\"}",
        ),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, port_file] = args.as_slice() else {
        eprintln!("usage: fake-github DIR PORT-FILE");
        std::process::exit(2);
    };
    let dir = PathBuf::from(dir);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::fs::write(port_file, port.to_string()).expect("port file");
    for s in listener.incoming().flatten() {
        serve(&dir, s);
    }
}
