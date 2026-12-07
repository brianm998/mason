// SPDX-License-Identifier: GPL-3.0-or-later

//! The version and build engine: from the facts about a train (its tags, MASON's records,
//! its files, its floor and hooks) to the last public release, the newest build, the default
//! version, the next build number, and one validation of a typed version. The facts are an
//! input; nothing here reads a repository or the network.
//!
//! The remote's tags are the history (a local clone can hold stale or moved tags). A tag
//! counts as public unless a record says it is private, or, with no record, the provider
//! reports its release as a draft: a tag MASON did not create is from before MASON.

use crate::config::{Scheme, Train};
use crate::tags::{fill_tag, match_tag};
use crate::version::Version;
use std::collections::BTreeMap;

/// One of MASON's own build records, reduced to what the rules read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub tag: String,
    pub version: String,
    pub build: u64,
    /// Public, or once public and since superseded.
    pub public: bool,
}

/// What the daemon found out. Every field is data it already read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Tag names on the remote, the authority. With no remote, the daemon gives the local ones.
    pub remote_tags: Vec<String>,
    pub local_tags: Vec<String>,
    /// For a remote tag with no record: whether the provider calls its release public
    /// (`Published` or `Missing` is true, `Draft` is false). Absent means public.
    pub provider: BTreeMap<String, bool>,
    pub records: Vec<Record>,
    /// The build numbers read from the train's build files.
    pub build_files: Vec<u64>,
    /// The version in the train's files, if it has any.
    pub files_version: Option<String>,
    /// The `store_hook`'s output.
    pub store_build: Option<u64>,
    /// Today's date in the train's calendar format (`calver`).
    pub calver: Option<String>,
    /// The `next` hook's output (`script`).
    pub script: Option<String>,
}

/// One build (or, for a legacy tag, one release) in the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub version: String,
    /// `None` for a legacy tag, which has no build number.
    pub build: Option<u64>,
    pub tag: String,
    pub public: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub scheme: Scheme,
    pub train: String,
    pub tag_pattern: String,
    pub last_public: Option<Entry>,
    pub newest: Option<Entry>,
    pub default_version: Option<String>,
    pub next_build: u64,
    /// Every tag name that exists, locally or on the remote.
    pub taken: Vec<String>,
}

/// The four rules a typed version must pass, in the order they are checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    WellFormed,
    AboveLastPublic,
    NotBelowNewest,
    TagTaken,
}

impl Rule {
    pub fn name(self) -> &'static str {
        match self {
            Rule::WellFormed => "well-formed",
            Rule::AboveLastPublic => "above-last-public",
            Rule::NotBelowNewest => "not-below-newest",
            Rule::TagTaken => "tag-taken",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub rule: Rule,
    pub message: String,
}

/// A typed version that passes: what it would be released as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub version: String,
    pub build: u64,
    pub tag: String,
}

/// The entries of the history: remote tags under the train's patterns, then records.
fn entries(train: &Train, f: &Facts) -> Vec<Entry> {
    let by_record: BTreeMap<&str, &Record> =
        f.records.iter().map(|r| (r.tag.as_str(), r)).collect();
    let mut out: Vec<Entry> = vec![];
    for tag in &f.remote_tags {
        let hit = match_tag(&train.tag, &train.name, tag).or_else(|| {
            train
                .legacy_tags
                .iter()
                .find_map(|p| match_tag(p, &train.name, tag))
        });
        let Some((v, build)) = hit else { continue };
        let public = match by_record.get(tag.as_str()) {
            Some(r) => r.public,
            None => f.provider.get(tag).copied().unwrap_or(true),
        };
        out.push(Entry {
            version: v.text(),
            build,
            tag: tag.clone(),
            public,
        });
    }
    for r in &f.records {
        if out.iter().any(|e| e.tag == r.tag) || Version::parse_release(&r.version).is_none() {
            continue;
        }
        out.push(Entry {
            version: r.version.clone(),
            build: Some(r.build),
            tag: r.tag.clone(),
            public: r.public,
        });
    }
    out
}

fn ver(e: &Entry) -> Version {
    Version::parse_release(&e.version).unwrap_or_else(|| Version::parse("0.0.0").unwrap())
}

/// The newest build: the highest build number's, or with no numbers (a legacy history) the
/// highest version's.
fn newest_of(es: &[Entry]) -> Option<Entry> {
    es.iter()
        .filter(|e| e.build.is_some())
        .max_by_key(|e| (e.build, ver(e)))
        .or_else(|| es.iter().max_by_key(|e| ver(e)))
        .cloned()
}

/// The newest public release: the highest version, and of that the highest build.
fn last_public_of(es: &[Entry]) -> Option<Entry> {
    es.iter()
        .filter(|e| e.public)
        .max_by_key(|e| (ver(e), e.build))
        .cloned()
}

/// Work out the plan for `train` from `facts`.
pub fn plan(train: &Train, facts: &Facts) -> Plan {
    let es = entries(train, facts);
    let newest = newest_of(&es);
    let last_public = last_public_of(&es);

    let default_version = match train.version.scheme {
        Scheme::Calver => facts.calver.clone(),
        Scheme::Script => facts.script.clone(),
        Scheme::Semver => match (&newest, &last_public) {
            (None, _) => Some(
                facts
                    .files_version
                    .clone()
                    .unwrap_or_else(|| "0.1.0".to_string()),
            ),
            (Some(n), lp) => {
                let n_public = es.iter().any(|e| e.version == n.version && e.public);
                match lp {
                    Some(lp) if n_public || ver(lp) > ver(n) => Some(ver(lp).next_patch().text()),
                    _ => Some(n.version.clone()),
                }
            }
        },
    };

    let from_tags = facts
        .remote_tags
        .iter()
        .chain(&facts.local_tags)
        .filter_map(|t| {
            match_tag(&train.tag, &train.name, t)
                .and_then(|(_, b)| b)
                .or_else(|| {
                    train
                        .legacy_tags
                        .iter()
                        .find_map(|p| match_tag(p, &train.name, t).and_then(|(_, b)| b))
                })
        });
    let next_build = from_tags
        .chain(facts.build_files.iter().copied())
        .chain(facts.records.iter().map(|r| r.build))
        .chain(train.build.floor)
        .chain(facts.store_build)
        .max()
        .unwrap_or(0)
        + 1;

    let mut taken: Vec<String> = facts.remote_tags.clone();
    for t in &facts.local_tags {
        if !taken.contains(t) {
            taken.push(t.clone());
        }
    }
    Plan {
        scheme: train.version.scheme,
        train: train.name.clone(),
        tag_pattern: train.tag.clone(),
        last_public,
        newest,
        default_version,
        next_build,
        taken,
    }
}

impl Plan {
    /// The one validation of a typed version, shared by the daemon, the CLI and the monitors.
    pub fn check(&self, typed: &str) -> Result<Verdict, Refusal> {
        let refuse = |rule, message: String| Err(Refusal { rule, message });
        let parsed = match self.scheme {
            Scheme::Semver => match Version::parse_release(typed) {
                Some(v) => Some(v),
                None => {
                    return refuse(
                        Rule::WellFormed,
                        format!("{typed:?} is not a version: write it as X.Y.Z, like 3.1.0"),
                    )
                }
            },
            _ => {
                let ok = !typed.is_empty()
                    && typed
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
                    && !typed.starts_with(['.', '-'])
                    && !typed.contains("..");
                if !ok {
                    return refuse(
                        Rule::WellFormed,
                        format!("{typed:?} is not a version: letters, digits and . _ - + only"),
                    );
                }
                None
            }
        };
        if let Some(v) = &parsed {
            if let Some(lp) = &self.last_public {
                if *v <= ver(lp) {
                    return refuse(
                        Rule::AboveLastPublic,
                        format!(
                            "{typed} is not above the last public release, {}",
                            lp.version
                        ),
                    );
                }
            }
            if let Some(n) = &self.newest {
                if *v < ver(n) {
                    return refuse(
                        Rule::NotBelowNewest,
                        format!("{typed} is below the newest build's version, {}", n.version),
                    );
                }
            }
        }
        let tag = fill_tag(&self.tag_pattern, &self.train, typed, Some(self.next_build));
        if self.taken.contains(&tag) {
            return refuse(
                Rule::TagTaken,
                format!("the tag {tag} already exists (locally or on the remote)"),
            );
        }
        Ok(Verdict {
            version: typed.to_string(),
            build: self.next_build,
            tag,
        })
    }
}
