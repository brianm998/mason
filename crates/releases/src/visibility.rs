// SPDX-License-Identifier: GPL-3.0-or-later

//! What the forge's answer about a draft means for the build's visibility (task 1696,
//! decision 1822). Pure: the daemon asks the provider and applies the changes this returns.
//!
//! Nothing here publishes anything. The owner makes a build public on GitHub; this notices.
//!
//! - draft (or superseded) build, forge says published: the build is `public`, and every
//!   `draft` build of the train with a lower build number becomes `superseded`;
//! - draft (or superseded) build, forge says gone: `discarded`;
//! - `public`, `failed` and `discarded` builds are never touched; a newer draft than the
//!   public build stays `draft`.

/// A build's visibility, as `mason_core::ReleaseVisibility` (this crate has no core dependency).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V {
    Draft,
    Public,
    Superseded,
    Discarded,
    Failed,
}

/// What the provider said of a build's release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Draft,
    Published,
    Missing,
}

/// A build of one train, with what the provider said (`None`: not asked, or it failed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub build: u64,
    pub visibility: V,
    pub seen: Option<Seen>,
}

/// A change to apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub build: u64,
    pub to: V,
    pub observed: String,
}

/// Whether the watcher asks the provider about a build in this state.
pub fn watched(v: V) -> bool {
    matches!(v, V::Draft | V::Superseded)
}

/// The changes the answers make, oldest build first.
pub fn changes(rows: &[Row]) -> Vec<Change> {
    let mut out: Vec<Change> = vec![];
    let mut published: Vec<u64> = vec![];
    for r in rows.iter().filter(|r| watched(r.visibility)) {
        match r.seen {
            Some(Seen::Published) => {
                published.push(r.build);
                out.push(Change {
                    build: r.build,
                    to: V::Public,
                    observed: "the release was published on the forge".into(),
                });
            }
            Some(Seen::Missing) => out.push(Change {
                build: r.build,
                to: V::Discarded,
                observed: "the draft is gone from the forge".into(),
            }),
            _ => {}
        }
    }
    let Some(newest) = published.iter().max().copied() else {
        out.sort_by_key(|c| c.build);
        return out;
    };
    // A build published or discarded in this pass is not superseded as well.
    for r in rows {
        if r.visibility == V::Draft && r.build < newest && !out.iter().any(|c| c.build == r.build) {
            out.push(Change {
                build: r.build,
                to: V::Superseded,
                observed: format!("build {newest} was published"),
            });
        }
    }
    out.sort_by_key(|c| c.build);
    out
}

/// The builds a cleanup may delete: the superseded ones.
pub fn cleanup_candidates(rows: &[(u64, V)]) -> Vec<u64> {
    let mut v: Vec<u64> = rows
        .iter()
        .filter(|(_, v)| *v == V::Superseded)
        .map(|(b, _)| *b)
        .collect();
    v.sort_unstable();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(build: u64, visibility: V, seen: Option<Seen>) -> Row {
        Row {
            build,
            visibility,
            seen,
        }
    }

    fn to(c: &[Change]) -> Vec<(u64, V)> {
        c.iter().map(|c| (c.build, c.to)).collect()
    }

    #[test]
    fn a_published_draft_is_public_and_older_drafts_are_superseded() {
        let c = changes(&[
            row(7, V::Draft, Some(Seen::Draft)),
            row(8, V::Draft, Some(Seen::Published)),
            row(9, V::Draft, Some(Seen::Draft)),
        ]);
        assert_eq!(to(&c), vec![(7, V::Superseded), (8, V::Public)]);
    }

    #[test]
    fn a_newer_draft_stays_a_draft() {
        let c = changes(&[row(7, V::Public, None), row(8, V::Draft, Some(Seen::Draft))]);
        assert!(c.is_empty());
    }

    #[test]
    fn a_gone_draft_is_discarded_and_not_superseded() {
        let c = changes(&[
            row(7, V::Draft, Some(Seen::Missing)),
            row(8, V::Draft, Some(Seen::Published)),
        ]);
        assert_eq!(to(&c), vec![(7, V::Discarded), (8, V::Public)]);
    }

    #[test]
    fn public_and_failed_builds_are_never_touched() {
        let c = changes(&[
            row(5, V::Failed, Some(Seen::Missing)),
            row(6, V::Public, Some(Seen::Missing)),
            row(7, V::Draft, Some(Seen::Published)),
        ]);
        assert_eq!(to(&c), vec![(7, V::Public)]);
    }

    #[test]
    fn a_superseded_build_published_later_becomes_public() {
        let c = changes(&[
            row(7, V::Superseded, Some(Seen::Published)),
            row(8, V::Public, None),
        ]);
        assert_eq!(to(&c), vec![(7, V::Public)]);
    }

    #[test]
    fn only_superseded_builds_are_candidates() {
        let c = cleanup_candidates(&[(9, V::Draft), (8, V::Superseded), (7, V::Public)]);
        assert_eq!(c, vec![8]);
    }
}
