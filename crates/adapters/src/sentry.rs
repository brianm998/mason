// SPDX-License-Identifier: GPL-3.0-or-later

//! Sentry as a crash service (s1418): a project's new and regressed issues, the latest
//! event's stack and the releases, over Sentry's REST API. Read only. Everything goes
//! through an [`Http`], so tests replay recorded responses; the token is a reference, sent
//! as a header and never on a command line.

use crate::github::TokenRef;
use crate::jenkins::enc;
use mason_adapter_api::http::{Http, Request};
use serde_json::Value;
use std::sync::Arc;

/// Issues or releases asked for at once. One page is read.
const PAGE: usize = 100;

/// The marker of a regression whose time the issue's activity does not give.
pub const UNDATED: &str = "regressed";

pub struct Sentry {
    http: Arc<dyn Http>,
    api: String,
    org: String,
    project: String,
    token: TokenRef,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub id: String,
    pub title: String,
    pub culprit: String,
    pub count: u64,
    pub url: String,
    /// `None`: a new issue. `Some`: a regressed one, with what names this regression (the
    /// time of its latest `set_regression` activity, else [`UNDATED`]).
    pub regression: Option<String>,
    /// Read for a regressed issue only (the list does not say).
    pub last_release: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub file: String,
    pub function: String,
    pub line: Option<u64>,
    pub in_app: bool,
}

/// The latest event of an issue.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Event {
    pub exception: Option<String>,
    pub release: Option<String>,
    /// The outermost call first, as Sentry orders them.
    pub frames: Vec<Frame>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub created: String,
    pub commit: Option<String>,
    pub git_ref: Option<String>,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from)
}

impl Sentry {
    pub fn new(
        http: Arc<dyn Http>,
        api: &str,
        org: &str,
        project: &str,
        token: TokenRef,
    ) -> Sentry {
        Sentry {
            http,
            api: api.trim_end_matches('/').to_string(),
            org: org.to_string(),
            project: project.to_string(),
            token,
        }
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        let token = self.token.read().map_err(|e| e.to_string())?;
        let url = format!("{}/api/0/{path}", self.api);
        let req = Request::get(&url)
            .with("Authorization", &format!("Bearer {token}"))
            .with("Accept", "application/json")
            .with("User-Agent", "mason");
        let r = self
            .http
            .send(&req)
            .map_err(|e| format!("Sentry did not answer: {e}"))?;
        if !(200..300).contains(&r.status) {
            return Err(format!("Sentry answered {} for {path}", r.status));
        }
        serde_json::from_str(&r.body)
            .map_err(|e| format!("Sentry's answer for {path} is not JSON: {e}"))
    }

    fn list(&self, path: &str) -> Result<Vec<Value>, String> {
        match self.get(path)? {
            Value::Array(a) => Ok(a),
            _ => Err(format!("Sentry's answer for {path} is not a list")),
        }
    }

    /// The unresolved issues Sentry calls new or regressed, most recently seen first.
    pub fn issues(&self) -> Result<Vec<Issue>, String> {
        let mut out: Vec<Issue> = vec![];
        // Regressed first: an issue in both lists is a regression.
        for regressed in [true, false] {
            let which = if regressed { "regressed" } else { "new" };
            let query = enc(&format!("is:unresolved is:{which}"));
            let path = format!(
                "projects/{}/{}/issues/?query={query}&sort=date&limit={PAGE}",
                enc(&self.org),
                enc(&self.project)
            );
            for v in self.list(&path)? {
                let Some(id) = text(&v["id"]) else {
                    continue;
                };
                if out.iter().any(|i| i.id == id) {
                    continue;
                }
                let (regression, last_release) = if regressed {
                    let (marker, release) = self.regression(&id)?;
                    (Some(marker), release)
                } else {
                    (None, None)
                };
                out.push(Issue {
                    title: text(&v["title"]).unwrap_or_default(),
                    culprit: text(&v["culprit"]).unwrap_or_default(),
                    // Sentry gives the count as text.
                    count: v["count"]
                        .as_u64()
                        .or_else(|| v["count"].as_str().and_then(|s| s.parse().ok()))
                        .unwrap_or(0),
                    url: text(&v["permalink"]).unwrap_or_default(),
                    id,
                    regression,
                    last_release,
                });
            }
        }
        Ok(out)
    }

    /// What names an issue's current regression, and the last release it was seen in.
    fn regression(&self, id: &str) -> Result<(String, Option<String>), String> {
        let v = self.get(&format!(
            "organizations/{}/issues/{}/",
            enc(&self.org),
            enc(id)
        ))?;
        let marker = v["activity"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["type"] == "set_regression")
            .filter_map(|a| text(&a["dateCreated"]))
            .max()
            .unwrap_or_else(|| UNDATED.into());
        Ok((marker, text(&v["lastRelease"]["version"])))
    }

    pub fn latest_event(&self, id: &str) -> Result<Event, String> {
        let v = self.get(&format!(
            "organizations/{}/issues/{}/events/latest/",
            enc(&self.org),
            enc(id)
        ))?;
        let release = text(&v["release"]["version"]).or_else(|| {
            v["tags"]
                .as_array()?
                .iter()
                .find(|t| t["key"] == "release")
                .and_then(|t| text(&t["value"]))
        });
        // The last exception of a chain is the one that was raised.
        let thrown = v["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["type"] == "exception")
            .filter_map(|e| e["data"]["values"].as_array()?.last())
            .next_back();
        let mut event = Event {
            release,
            ..Event::default()
        };
        let Some(x) = thrown else {
            return Ok(event);
        };
        let parts: Vec<String> = [text(&x["type"]), text(&x["value"])]
            .into_iter()
            .flatten()
            .collect();
        event.exception = Some(parts.join(": ")).filter(|s| !s.is_empty());
        event.frames = x["stacktrace"]["frames"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| Frame {
                file: text(&f["filename"])
                    .or_else(|| text(&f["absPath"]))
                    .or_else(|| text(&f["module"]))
                    .unwrap_or_default(),
                function: text(&f["function"]).unwrap_or_default(),
                line: f["lineNo"].as_u64(),
                in_app: f["inApp"].as_bool().unwrap_or(false),
            })
            .collect();
        Ok(event)
    }

    /// The project's releases, as Sentry lists them (newest first).
    pub fn releases(&self) -> Result<Vec<Release>, String> {
        let path = format!(
            "projects/{}/{}/releases/?per_page={PAGE}",
            enc(&self.org),
            enc(&self.project)
        );
        Ok(self
            .list(&path)?
            .iter()
            .filter_map(|v| {
                Some(Release {
                    version: text(&v["version"])?,
                    created: text(&v["dateCreated"]).unwrap_or_default(),
                    commit: text(&v["lastCommit"]["id"]),
                    git_ref: text(&v["ref"]),
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_adapter_api::http::Recorded;

    const SCRIPT: &str = r#"[
      {"url": "/api/0/projects/acme/app/issues/?query=is%3Aunresolved%20is%3Aregressed",
       "response": {"body": [{"id": "2", "title": "Fatal: nil", "culprit": "Cart.total",
         "count": "7", "permalink": "https://sentry.example/issues/2/"}]}},
      {"url": "/api/0/organizations/acme/issues/2/events/latest/",
       "response": {"body": {"tags": [{"key": "release", "value": "app@2.0"}], "entries": [
         {"type": "breadcrumbs", "data": {}},
         {"type": "exception", "data": {"values": [
           {"type": "Wrapper", "value": "outer"},
           {"type": "NilError", "value": "unexpected nil", "stacktrace": {"frames": [
             {"filename": "main.swift", "function": "main", "lineNo": 3, "inApp": false},
             {"filename": "Cart.swift", "function": "total()", "lineNo": 41, "inApp": true}]}}]}}]}}},
      {"url": "/api/0/organizations/acme/issues/2/",
       "response": {"body": {"lastRelease": {"version": "app@2.0"}, "activity": [
         {"type": "set_regression", "dateCreated": "2026-01-02T00:00:00Z"},
         {"type": "note", "dateCreated": "2026-09-01T00:00:00Z"},
         {"type": "set_regression", "dateCreated": "2026-03-04T00:00:00Z"}]}}},
      {"url": "/api/0/projects/acme/app/issues/?query=is%3Aunresolved%20is%3Anew",
       "response": {"body": [{"id": "1", "title": "Crash", "count": 1},
         {"id": "2", "title": "listed twice"}]}},
      {"url": "/api/0/projects/acme/app/releases/",
       "response": {"body": [
         {"version": "app@2.0", "dateCreated": "2026-02-01T00:00:00Z", "ref": "v2.0",
          "lastCommit": {"id": "0123456789abcdef"}},
         {"version": "app@1.0", "dateCreated": "2026-01-01T00:00:00Z", "ref": null,
          "lastCommit": null}]}}
    ]"#;

    fn sentry(script: &str) -> (Arc<Recorded>, Sentry) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.keep().join("token");
        std::fs::write(&file, "recorded-token\n").unwrap();
        let http = Arc::new(Recorded::from_json(script).unwrap());
        let s = Sentry::new(
            http.clone(),
            "http://127.0.0.1:1/",
            "acme",
            "app",
            TokenRef::File(file),
        );
        (http, s)
    }

    #[test]
    fn reads_issues_the_latest_stack_and_releases() {
        let (http, s) = sentry(SCRIPT);
        let issues = s.issues().unwrap();
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert_eq!(issues[0].id, "2");
        assert_eq!(issues[0].count, 7);
        assert_eq!(issues[0].url, "https://sentry.example/issues/2/");
        assert_eq!(
            issues[0].regression.as_deref(),
            Some("2026-03-04T00:00:00Z")
        );
        assert_eq!(issues[0].last_release.as_deref(), Some("app@2.0"));
        assert_eq!((issues[1].id.as_str(), &issues[1].regression), ("1", &None));
        assert_eq!(issues[1].count, 1);

        let e = s.latest_event("2").unwrap();
        assert_eq!(e.exception.as_deref(), Some("NilError: unexpected nil"));
        assert_eq!(e.release.as_deref(), Some("app@2.0"));
        assert_eq!(e.frames.len(), 2);
        assert!(e.frames[1].in_app && !e.frames[0].in_app);
        assert_eq!(e.frames[1].line, Some(41));

        let r = s.releases().unwrap();
        assert_eq!(r[0].commit.as_deref(), Some("0123456789abcdef"));
        assert_eq!(r[0].git_ref.as_deref(), Some("v2.0"));
        assert_eq!(
            (r[1].version.as_str(), r[1].commit.as_deref()),
            ("app@1.0", None)
        );
        assert!(http.unused().is_empty(), "{:?}", http.unused());
        for q in http.requests() {
            assert_eq!(q.method, "GET");
            assert!(q
                .headers
                .iter()
                .any(|(k, v)| k == "Authorization" && v == "Bearer recorded-token"));
        }
    }

    #[test]
    fn an_error_answer_is_an_error() {
        let (_, s) = sentry(r#"[{"url": "/issues/", "response": {"status": 401, "body": {}}}]"#);
        let e = s.issues().unwrap_err();
        assert!(e.contains("401"), "{e}");
    }
}
