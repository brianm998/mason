// SPDX-License-Identifier: GPL-3.0-or-later

//! The halves of a red batch whose cause was not found (#4325, decision 4052).
//!
//! Nobody is sent back: the suspects stay in the landing queue and are divided into two halves,
//! each tested as a batch of its own. A member leaves its half when it has a verdict or its head
//! changed. Kept in `meta`, so a restart keeps the division.

use crate::daemon::Daemon;
use mason_core::TaskId;
use serde_json::{json, Value};

/// One task's place in a division.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Member {
    pub task: u64,
    /// The head it was queued at: another one is another change.
    pub head: String,
    /// The red batch that was divided, and which half of it: together the half's name.
    pub batch: u64,
    pub half: u8,
    /// Every task of the batch first divided. Halves of one family run one at a time, and a
    /// test red in two of them is not taken for the base's own (#3569).
    pub family: Vec<u64>,
    /// Why the batch was divided.
    pub why: String,
}

impl Member {
    /// "half 1 of red batch #7".
    pub(crate) fn label(&self) -> String {
        format!("half {} of red batch #{}", self.half, self.batch)
    }
}

fn key(project: &str) -> String {
    format!("landing_division:{project}")
}

fn decode(value: Option<String>) -> Vec<Member> {
    let rows: Vec<Value> = value
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    rows.iter()
        .filter_map(|v| {
            Some(Member {
                task: v["task"].as_u64()?,
                head: v["head"].as_str()?.to_string(),
                batch: v["batch"].as_u64()?,
                half: u8::try_from(v["half"].as_u64()?).ok()?,
                family: v["family"]
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_u64)
                    .collect(),
                why: v["why"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect()
}

fn encode(all: &[Member]) -> String {
    let rows: Vec<Value> = all
        .iter()
        .map(|m| {
            json!({
                "task": m.task,
                "head": m.head,
                "batch": m.batch,
                "half": m.half,
                "family": m.family,
                "why": m.why,
            })
        })
        .collect();
    Value::from(rows).to_string()
}

pub(crate) fn read(store: &mason_store::Store, project: &str) -> Vec<Member> {
    decode(store.meta(&key(project)).ok().flatten())
}

fn edit(d: &Daemon, project: &str, change: impl FnOnce(&mut Vec<Member>) + Send + 'static) {
    let done = d.store.edit_meta(&key(project), move |old| {
        let mut all = decode(old);
        change(&mut all);
        Some(encode(&all))
    });
    if let Err(error) = done {
        tracing::warn!(project, %error, "could not keep the halves of a red batch");
    }
}

/// The two halves of `suspects`, in their order; the first takes the odd one.
fn halves<T>(suspects: &[T]) -> (&[T], &[T]) {
    suspects.split_at(suspects.len().div_ceil(2))
}

/// Divide `suspects` (task and queued head) of red batch `batch`, whose members were `members`.
/// Returns the tasks of the two halves; the second is empty for a lone suspect.
pub(crate) fn divide(
    d: &Daemon,
    project: &str,
    batch: u64,
    members: &[u64],
    suspects: &[(u64, String)],
    why: &str,
) -> (Vec<u64>, Vec<u64>) {
    let mut family: Vec<u64> = read(&d.store, project)
        .into_iter()
        .filter(|m| members.contains(&m.task))
        .flat_map(|m| m.family)
        .chain(members.iter().copied())
        .collect();
    family.sort_unstable();
    family.dedup();
    let (first, second) = halves(suspects);
    let new: Vec<Member> = [(1, first), (2, second)]
        .into_iter()
        .flat_map(|(half, tasks)| {
            tasks.iter().map({
                let family = &family;
                move |(task, head)| Member {
                    task: *task,
                    head: head.clone(),
                    batch,
                    half,
                    family: family.clone(),
                    why: why.to_string(),
                }
            })
        })
        .collect();
    let ids = |h: &[(u64, String)]| h.iter().map(|(t, _)| *t).collect();
    let out = (ids(first), ids(second));
    edit(d, project, move |all| {
        all.retain(|m| new.iter().all(|n| n.task != m.task));
        all.extend(new);
    });
    out
}

/// Are all of `members` (task and head) in one half? Such a batch is not searched when red.
pub(crate) fn is_half(all: &[Member], members: &[(u64, &str)]) -> bool {
    let mut name = None;
    !members.is_empty()
        && members.iter().all(|(task, head)| {
            all.iter()
                .find(|m| m.task == *task && m.head == *head)
                .is_some_and(|m| *name.get_or_insert((m.batch, m.half)) == (m.batch, m.half))
        })
}

/// The division, without the queued tasks whose head is no longer the one divided.
pub(crate) fn current(d: &Daemon, project: &str, queued: &[(u64, String)]) -> Vec<Member> {
    let mut all = read(&d.store, project);
    let moved: Vec<u64> = all
        .iter()
        .filter(|m| queued.iter().any(|(t, h)| *t == m.task && *h != m.head))
        .map(|m| m.task)
        .collect();
    if !moved.is_empty() {
        all.retain(|m| !moved.contains(&m.task));
        edit(d, project, move |v| v.retain(|m| !moved.contains(&m.task)));
    }
    all
}

/// `task` has a verdict: it leaves its half.
pub(crate) fn settled(d: &Daemon, task: TaskId) {
    let Some(project) = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.project))
        .and_then(|p| d.project(p).map(|p| p.id.clone()))
    else {
        return;
    };
    if read(&d.store, &project).iter().any(|m| m.task == task.0) {
        edit(d, &project, move |all| all.retain(|m| m.task != task.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(task: u64, half: u8) -> Member {
        Member {
            task,
            head: format!("h{task}"),
            batch: 7,
            half,
            family: vec![1, 2, 3],
            why: "the cap".into(),
        }
    }

    #[test]
    fn a_batch_is_a_half_only_when_every_member_is_in_the_same_one_at_its_head() {
        let all = decode(Some(encode(&[member(1, 1), member(2, 1), member(3, 2)])));
        assert!(is_half(&all, &[(1, "h1"), (2, "h2")]));
        assert!(is_half(&all, &[(3, "h3")]));
        assert!(!is_half(&all, &[(1, "h1"), (3, "h3")]));
        assert!(!is_half(&all, &[(1, "moved")]));
        assert!(!is_half(&all, &[(4, "h4")]));
        assert!(!is_half(&all, &[]));
    }

    #[test]
    fn halves_differ_by_at_most_one() {
        assert_eq!(halves(&[1, 2, 3]), (&[1, 2][..], &[3][..]));
        assert_eq!(halves(&[1]), (&[1][..], &[][..]));
    }
}
