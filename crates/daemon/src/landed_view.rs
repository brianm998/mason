// SPDX-License-Identifier: GPL-3.0-or-later

//! The LANDED view: the landed tasks of each project, grouped by the release that shipped
//! them, newest first. Which release holds a task comes from the release accounting snapshot
//! (worked out on a pool thread), so no git runs here.

use crate::releases::accounting::ReleaseTag;
use crate::views::Ctx;
use mason_core::{Priority, State};
use mason_protocol::{LandedCard, LandedColumn, LandedGroup, LandedView};
use std::collections::BTreeMap;

/// The newest cards a column keeps.
pub const CAP: usize = 200;
/// The heading of the group of tasks no release tag holds yet.
pub const NOT_RELEASED: &str = "Not released yet";

/// One project's release facts: its tags oldest first, and the oldest tag holding each task.
pub struct Releases<'a> {
    pub tags: &'a [ReleaseTag],
    pub task_tag: &'a BTreeMap<u64, String>,
}

/// Cap `cards` at the newest [`CAP`] and group them. Returns the groups and how many older
/// cards were left out. `releases` is `None` until the snapshot is ready; a project with no
/// release tags gets one group with an empty `release`.
pub fn group_cards(
    mut cards: Vec<LandedCard>,
    releases: Option<Releases>,
) -> (Vec<LandedGroup>, u32) {
    cards.sort_by_key(|c| std::cmp::Reverse((c.landed_ms, c.id)));
    let hidden = cards.len().saturating_sub(CAP) as u32;
    cards.truncate(CAP);
    if cards.is_empty() {
        return (vec![], hidden);
    }
    let Some(r) = releases.filter(|r| !r.tags.is_empty()) else {
        return (
            vec![LandedGroup {
                cards,
                ..Default::default()
            }],
            hidden,
        );
    };
    let mut fresh = vec![];
    let mut by_tag: BTreeMap<&str, Vec<LandedCard>> = BTreeMap::new();
    for c in cards {
        match r.task_tag.get(&c.id) {
            Some(t) if r.tags.iter().any(|x| &x.tag == t) => by_tag
                .entry(r.task_tag[&c.id].as_str())
                .or_default()
                .push(c),
            _ => fresh.push(c),
        }
    }
    let mut groups = vec![];
    if !fresh.is_empty() {
        groups.push(LandedGroup {
            release: NOT_RELEASED.into(),
            cards: fresh,
            ..Default::default()
        });
    }
    for t in r.tags.iter().rev() {
        if let Some(cards) = by_tag.remove(t.tag.as_str()) {
            groups.push(LandedGroup {
                release: t.release.clone(),
                tag: t.tag.clone(),
                released_ms: t.released_ms,
                cards,
            });
        }
    }
    (groups, hidden)
}

fn priority_name(p: Priority) -> &'static str {
    match p {
        Priority::Urgent => "urgent",
        Priority::High => "high",
        Priority::Normal => "normal",
        Priority::Low => "low",
    }
}

/// The landed tasks of `project` (empty: all), within the subscription's `Ctx::projects`.
pub fn landed(ctx: &Ctx, project: &str) -> LandedView {
    let in_scope = |p: &str| {
        (project.is_empty() || p == project)
            && (ctx.projects.is_empty() || ctx.projects.iter().any(|x| x == p))
    };
    let mut columns = vec![];
    for (pid, p) in &ctx.d.projects() {
        if !in_scope(&p.id) {
            continue;
        }
        let batches: BTreeMap<u64, u64> = ctx
            .d
            .store
            .batches(Some(&p.id), 100_000)
            .unwrap_or_default()
            .iter()
            .flat_map(|b| {
                b.landed
                    .split(',')
                    .filter_map(|x| x.parse::<u64>().ok())
                    .map(move |t| (t, b.id))
            })
            .collect();
        let cards: Vec<LandedCard> = ctx
            .w
            .tasks
            .values()
            .filter(|t| t.project == *pid && t.state == State::Landed)
            .map(|t| LandedCard {
                id: t.id.0,
                key: format!("#{}", t.id.0),
                title: t.title.clone(),
                landed_ms: t.state_entered_at.0,
                batch: batches.get(&t.id.0).copied().unwrap_or(0),
                priority: priority_name(t.priority).into(),
            })
            .collect();
        if cards.is_empty() {
            continue;
        }
        let snap = ctx
            .d
            .release_accounts()
            .get(&p.id)
            .filter(|s| s.error.is_none());
        let (groups, hidden) = group_cards(
            cards,
            snap.as_ref().map(|s| Releases {
                tags: &s.releases,
                task_tag: &s.task_release,
            }),
        );
        columns.push(LandedColumn {
            project: p.id.clone(),
            groups,
            hidden,
        });
    }
    LandedView {
        project: project.to_string(),
        columns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: u64, at: u64) -> LandedCard {
        LandedCard {
            id,
            key: format!("#{id}"),
            landed_ms: at,
            ..Default::default()
        }
    }

    fn tag(t: &str, at: u64) -> ReleaseTag {
        ReleaseTag {
            tag: t.into(),
            release: t.into(),
            released_ms: at,
        }
    }

    fn ids(g: &LandedGroup) -> Vec<u64> {
        g.cards.iter().map(|c| c.id).collect()
    }

    #[test]
    fn tasks_land_in_the_release_that_holds_them_newest_release_first() {
        let tags = [tag("v1", 100), tag("v2", 200)];
        let task_tag: BTreeMap<u64, String> =
            [(1, "v1".to_string()), (2, "v1".into()), (3, "v2".into())].into();
        let cards = vec![
            card(1, 10),
            card(2, 20),
            card(3, 30),
            card(4, 40),
            card(5, 50),
        ];
        let (g, hidden) = group_cards(
            cards,
            Some(Releases {
                tags: &tags,
                task_tag: &task_tag,
            }),
        );
        assert_eq!(hidden, 0);
        let names: Vec<&str> = g.iter().map(|x| x.release.as_str()).collect();
        assert_eq!(names, vec![NOT_RELEASED, "v2", "v1"]);
        assert_eq!(ids(&g[0]), vec![5, 4]);
        assert_eq!(ids(&g[1]), vec![3]);
        assert_eq!(ids(&g[2]), vec![2, 1]);
        assert_eq!((g[2].tag.as_str(), g[2].released_ms), ("v1", 100));
    }

    #[test]
    fn no_trains_or_no_snapshot_gives_one_unheaded_group() {
        let cards = vec![card(1, 10), card(2, 20)];
        let (g, _) = group_cards(cards.clone(), None);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].release, "");
        assert_eq!(ids(&g[0]), vec![2, 1]);
        let empty = BTreeMap::new();
        let (g, _) = group_cards(
            cards,
            Some(Releases {
                tags: &[],
                task_tag: &empty,
            }),
        );
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].release, "");
    }

    #[test]
    fn a_column_keeps_the_newest_200_and_counts_the_rest() {
        let cards: Vec<LandedCard> = (0..250).map(|i| card(i, i * 10)).collect();
        let (g, hidden) = group_cards(cards, None);
        assert_eq!(hidden, 50);
        assert_eq!(g[0].cards.len(), CAP);
        assert_eq!(g[0].cards[0].id, 249);
        assert_eq!(g[0].cards[CAP - 1].id, 50);
    }

    #[test]
    fn nothing_landed_gives_no_group() {
        assert!(group_cards(vec![], None).0.is_empty());
    }
}
