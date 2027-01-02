// SPDX-License-Identifier: GPL-3.0-or-later

//! The project's outside services, built from its `[host]`, `[ci]` and
//! `[tracker]` sections. One GitHub object serves all three roles.

use crate::config::{CiCfg, CiKind, HostCfg, ProjectCfg, ReleaseCfg, TrackerCfg};
use mason_adapter_api::http::Curl;
use mason_adapter_api::release_provider::ReleaseProvider;
use mason_adapter_api::service::*;
use mason_adapters::fakehost::{CommandCi, FakeHost};
use mason_adapters::generic::Generic;
use mason_adapters::github::{GitHub, TokenRef};
use mason_adapters::jenkins::Jenkins;
use mason_plugins::adapters::{PluginCi, PluginHost, PluginRelease, PluginTracker};
use std::sync::Arc;

pub fn token(r: &str) -> Result<TokenRef, String> {
    TokenRef::parse(r)
}

fn github(api: &str, repo: &str, tok: &str, workflow: Option<String>) -> Result<GitHub, String> {
    let mut g = GitHub::new(Arc::new(Curl::default()), api, repo, token(tok)?)
        .with_kept(&kept(api, repo, tok));
    g.workflow = workflow;
    g.names_of = Some(crate::landing::ci_job_names);
    Ok(g)
}

/// What earlier looks learned of a repository through one token reference: a `GitHub` is built
/// for each look, and without this it would ask again who its token belongs to every time.
fn kept(api: &str, repo: &str, tok: &str) -> mason_adapters::github::Kept {
    use std::collections::HashMap;
    use std::sync::Mutex;
    type Key = (String, String, String);
    static KEPT: Mutex<Option<HashMap<Key, mason_adapters::github::Kept>>> = Mutex::new(None);
    KEPT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .entry((api.into(), repo.into(), tok.into()))
        .or_default()
        .clone()
}

fn infra_of(c: Option<&CiCfg>) -> Option<Vec<String>> {
    c.filter(|c| c.infra_judge)
        .map(|c| c.infra_patterns.clone())
}

/// A plugin's adapter, built only if the owner approved the extension's exact bytes.
fn plugin_parts(
    p: &ProjectCfg,
    kind: &str,
    name: &str,
) -> Result<(mason_plugins::host::Launch, mason_plugins::Manifest), String> {
    crate::plugins::approved_provider(p, &format!("adapter:{kind}:{name}"))
}

const PLUGIN_CALL: std::time::Duration = std::time::Duration::from_secs(60);

pub fn host(p: &ProjectCfg) -> Result<Option<Arc<dyn GitHostAdapter>>, String> {
    Ok(match &p.services.host {
        None => None,
        Some(HostCfg::Github {
            api,
            repo,
            token,
            required_checks,
        }) => {
            let mut g = github(api, repo, token, None)?;
            g.required_checks = required_checks.clone();
            // Pull-request checks are judged by the same `[ci]` setting.
            g.infra = infra_of(p.services.ci.as_ref());
            Some(Arc::new(g))
        }
        Some(HostCfg::Plugin { name }) => {
            let (l, m) = plugin_parts(p, "host", name)?;
            Some(Arc::new(PluginHost::new(
                l,
                &m.name,
                m.protocol,
                name,
                PLUGIN_CALL,
            )))
        }
        Some(HostCfg::Fake {
            dir,
            remote,
            checks,
            require_approval,
            merge_queue,
        }) => Some(Arc::new(FakeHost {
            dir: dir.clone(),
            remote: remote.clone(),
            checks_cmd: checks.clone(),
            require_approval: *require_approval,
            merge_queue: *merge_queue,
        })),
    })
}

/// The project's release provider, beside `ci` (task 1687).
pub fn release(
    p: &ProjectCfg,
    data_dir: &std::path::Path,
) -> Result<Option<Arc<dyn ReleaseProvider>>, String> {
    Ok(match &p.services.release {
        None => None,
        Some(ReleaseCfg::Script {
            command,
            watch,
            dry_run_command,
            exit,
        }) => {
            let mut s = mason_adapters::release_script::ScriptRelease::new(
                &p.id,
                command.clone(),
                watch.clone(),
                exit.clone(),
                &data_dir.join("releases"),
                &p.path,
                p.remote.clone(),
            );
            s.dry_run_command = dry_run_command.clone();
            Some(Arc::new(s))
        }
        Some(ReleaseCfg::Plugin { name }) => {
            let (l, m) = plugin_parts(p, "release", name)?;
            Some(Arc::new(PluginRelease::new(
                l,
                &m.name,
                m.protocol,
                name,
                PLUGIN_CALL,
            )))
        }
        Some(ReleaseCfg::GithubActions {
            api,
            repo,
            token,
            train,
            ..
        }) => Some(Arc::new(
            mason_adapters::github_release::GitHubRelease::new(
                github(api, repo, token, None)?,
                train.clone(),
                std::env::temp_dir().join("mason-release"),
                p.base.clone(),
            ),
        )),
    })
}

pub type Ci = (Arc<dyn BuildSystemAdapter>, CiCfg);
pub type Tracker = (Arc<dyn TrackerAdapter>, TrackerCfg);

pub fn ci(p: &ProjectCfg) -> Result<Option<Ci>, String> {
    Ok(match &p.services.ci {
        None => None,
        Some(c) => {
            let a: Arc<dyn BuildSystemAdapter> = match &c.kind {
                CiKind::Plugin { name } => {
                    let (l, m) = plugin_parts(p, "ci", name)?;
                    Arc::new(PluginCi::new(l, &m.name, m.protocol, name, PLUGIN_CALL))
                }
                CiKind::GithubActions {
                    api,
                    repo,
                    token,
                    workflow,
                } => {
                    let mut g = github(api, repo, token, workflow.clone())?;
                    g.infra = infra_of(Some(c));
                    g.required = c.required.clone();
                    Arc::new(g)
                }
                CiKind::Jenkins {
                    url,
                    job,
                    token: tok,
                    user,
                    crumb,
                } => {
                    let mut j = Jenkins::new(Arc::new(Curl::default()), url, job, token(tok)?);
                    j.user = user.clone();
                    j.crumb = *crumb;
                    Arc::new(j)
                }
                CiKind::Generic {
                    trigger,
                    status,
                    cwd,
                    token: tok,
                } => {
                    let mut g = Generic::new(trigger.clone(), status.clone(), cwd.clone())
                        .with_http(Arc::new(Curl::default()));
                    g.token = tok.as_deref().map(token).transpose()?;
                    Arc::new(g)
                }
                CiKind::Command {
                    trigger,
                    status,
                    cancel,
                    rerun,
                    cwd,
                } => Arc::new(CommandCi {
                    trigger: trigger.clone(),
                    status: status.clone(),
                    cancel: cancel.clone(),
                    rerun: rerun.clone(),
                    cwd: cwd.clone(),
                }),
            };
            Some((a, c.clone()))
        }
    })
}

pub fn tracker(p: &ProjectCfg) -> Result<Option<Tracker>, String> {
    Ok(match &p.services.tracker {
        None => None,
        Some(t) if t.plugin.is_some() => {
            let name = t.plugin.as_deref().unwrap_or_default();
            let (l, m) = plugin_parts(p, "tracker", name)?;
            Some((
                Arc::new(PluginTracker::new(
                    l,
                    &m.name,
                    m.protocol,
                    name,
                    PLUGIN_CALL,
                )),
                t.clone(),
            ))
        }
        Some(t) => Some((
            Arc::new(github(&t.api, &t.repo, &t.token, None)?),
            t.clone(),
        )),
    })
}

/// A host a new repository can be created on (New Project wizard).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostChoice {
    /// What `[host]` names it: `github`, or the plugin's name.
    pub name: String,
    pub label: String,
    /// What the owner must provide (a token reference, an API URL).
    pub needs: Vec<String>,
}

/// GitHub always, plus every approved host plugin (of the given projects) that declares
/// `create_repo`. "Fully local" is not a host; the wizard offers it itself.
pub fn hosts_that_can_create(projects: &[ProjectCfg]) -> Vec<HostChoice> {
    let mut out = vec![HostChoice {
        name: "github".into(),
        label: "GitHub".into(),
        needs: vec![
            "a token reference (env:NAME or file:/path)".into(),
            "an API URL, only for GitHub Enterprise".into(),
        ],
    }];
    for p in projects {
        for name in crate::plugins::approved_names(p, "adapter:host:") {
            if out.iter().any(|c| c.name == name) {
                continue;
            }
            let Ok((l, m)) = plugin_parts(p, "host", &name) else {
                continue;
            };
            let h = PluginHost::new(l, &m.name, m.protocol, &name, PLUGIN_CALL);
            if h.capabilities().create_repo {
                out.push(HostChoice {
                    label: name.clone(),
                    name,
                    needs: vec![
                        "a token reference (env:NAME or file:/path)".into(),
                        "an API URL, for a self-hosted server".into(),
                    ],
                });
            }
        }
    }
    out
}

/// A GitHub host for the account behind a token, with no repository yet. The token is read
/// only when a call is made and is never part of an error.
pub fn account_host(api: &str, token_ref: &str) -> Result<GitHub, String> {
    Ok(GitHub::for_account(
        Arc::new(Curl::default()),
        api,
        token(token_ref)?,
    ))
}

/// The host adapter of an approved host plugin called `name`, found among `projects`, for an
/// account-level call (`create_repo`) with no repository yet.
pub fn plugin_account_host(
    projects: &[ProjectCfg],
    name: &str,
) -> Result<Arc<dyn GitHostAdapter>, String> {
    for p in projects {
        if !crate::plugins::approved_names(p, "adapter:host:").contains(&name.to_string()) {
            continue;
        }
        let (l, m) = plugin_parts(p, "host", name)?;
        return Ok(Arc::new(PluginHost::new(
            l,
            &m.name,
            m.protocol,
            name,
            PLUGIN_CALL,
        )));
    }
    Err(format!("no approved host extension called {name:?}"))
}

#[cfg(test)]
mod create_repo_tests {
    use super::*;

    #[test]
    fn hosts_that_can_create_lists_github_and_no_projects_means_only_github() {
        let v = hosts_that_can_create(&[]);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].name, "github");
        assert!(!v[0].needs.is_empty());
    }

    #[test]
    fn an_account_host_refuses_a_bad_token_reference_without_echoing_it() {
        let e = account_host("https://api.github.com", "ghp_secretvalue")
            .err()
            .unwrap();
        assert!(e.contains("env:NAME"));
    }
}
