// SPDX-License-Identifier: GPL-3.0-or-later

//! A backed-up landing queue (`[combine]` in `landing.toml`): when it counts as backed up, and
//! which waiting tasks make up the one large batch that drains it.
//!
//! The decision takes plain facts, so it needs no clock and no daemon. The members are picked by
//! merging the tasks one after another on the base's tip, each on what the earlier ones made:
//! only a real conflict keeps a task out, never a guess about what two changes touch.

use crate::appendonly;
use crate::batch::{Batch, BatchTask};
use crate::config::Combine;
use crate::git::{self, GitError};
use crate::predict;
use std::time::Duration;

/// What is known of a project's queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Waiting tasks that may join a combined batch.
    pub eligible: usize,
    /// How long the oldest of them has been ready.
    pub oldest_wait: Duration,
    /// The batches the normal plan would need to land them.
    pub planned_batches: usize,
    /// How long ago a combined batch of the project was last dissolved.
    pub since_dissolve: Option<Duration>,
}

/// Why the queue counts as backed up, or `None` when it does not: every condition must hold.
pub fn backed_up(rules: &Combine, f: &Facts) -> Option<String> {
    let cooling = f.since_dissolve.is_some_and(|d| d < rules.cooldown);
    if !rules.enabled
        || f.eligible < rules.min_tasks
        || f.oldest_wait < rules.min_wait
        || f.planned_batches < rules.min_batches
        || cooling
    {
        return None;
    }
    let mins = f.oldest_wait.as_secs() / 60;
    Some(format!(
        "{} tasks wait, the oldest {}h{:02}m, and the normal plan needs {} batches",
        f.eligible,
        mins / 60,
        mins % 60,
        f.planned_batches
    ))
}

/// The members of a combined batch, and who was left out and why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picked {
    /// In the order they merge.
    pub members: Vec<u64>,
    pub left_out: Vec<(u64, String)>,
}

/// Merge `tasks`, already in queue order, one after another on `base_tip`, and keep the ones
/// that merge, up to `max_tasks`. A conflict the known resolvers (`batch.known`,
/// `batch.json_union`) settle is settled as batch assembly does, in `batch.int_wt`, a scratch
/// worktree this removes again; no resolver command and no agent session is asked. A task that
/// would rewrite an `append_only` file is left out too.
pub fn pick(
    batch: &Batch,
    base_tip: &str,
    tasks: &[BatchTask],
    append_only: &[String],
    max_tasks: usize,
) -> Result<Picked, GitError> {
    let batch = Batch {
        resolver: None,
        agent: None,
        check: None,
        ..batch.clone()
    };
    let mut out = Picked::default();
    let mut tree_of = base_tip.to_string();
    let mut used_worktree = false;
    for t in tasks {
        if out.members.len() >= max_tasks {
            out.left_out
                .push((t.id, format!("over the size cap of {max_tasks} tasks")));
            continue;
        }
        if git::is_ancestor(batch.repo, &t.head, &tree_of) {
            out.members.push(t.id);
            continue;
        }
        // A conflict resolved while the task waited is merged in place of the head (#3052).
        let mut sources = vec![t.head.clone()];
        if let Some(ahead) = batch.ahead_commit(t) {
            sources.insert(0, ahead);
        }
        let mut merged = None;
        let mut why = String::new();
        for source in &sources {
            let (tree, conflicts) = match predict::merge_tree(batch.repo, &tree_of, source) {
                Ok(x) => x,
                Err(e) => {
                    why = format!("git could not merge it: {e}");
                    continue;
                }
            };
            if conflicts.is_empty() {
                merged = Some(predict::commit_tree(batch.repo, &tree, &[&tree_of, source]));
                break;
            }
            let hard = predict::unresolvable(batch.known, batch.json_union, &conflicts);
            if !hard.is_empty() {
                why = format!("conflicts in {}", hard.join(", "));
                continue;
            }
            used_worktree = true;
            match batch.merge_with_resolvers(t, source, base_tip, &tree_of)? {
                Ok(commit) => {
                    merged = Some(Ok(commit));
                    break;
                }
                Err(files) => why = format!("conflicts in {}", files.join(", ")),
            }
        }
        let next = match merged {
            Some(Ok(c)) => c,
            Some(Err(e)) => {
                out.left_out
                    .push((t.id, format!("git could not merge it: {e}")));
                continue;
            }
            None => {
                out.left_out.push((t.id, why));
                continue;
            }
        };
        if let Some((path, what)) = append_only_violation(batch.repo, append_only, base_tip, &next)?
        {
            out.left_out.push((
                t.id,
                format!("rewrites the append-only file {path}: {what}"),
            ));
            continue;
        }
        tree_of = next;
        out.members.push(t.id);
    }
    if used_worktree {
        batch.drop_side(batch.int_wt);
        let _ = git::run(batch.repo, &["branch", "-D", batch.int_branch]);
    }
    Ok(out)
}

/// The first of `paths` that `new` does not only append to, compared with `old`.
fn append_only_violation(
    repo: &std::path::Path,
    paths: &[String],
    old: &str,
    new: &str,
) -> Result<Option<(String, String)>, GitError> {
    let read = |rev: &str, path: &str| -> Result<String, GitError> {
        // A file absent at that revision reads as empty.
        let spec = format!("{rev}:{path}");
        if git::ok(repo, &["cat-file", "-e", &spec]) {
            git::run(repo, &["show", &spec])
        } else {
            Ok(String::new())
        }
    };
    for path in paths {
        let (a, b) = (read(old, path)?, read(new, path)?);
        if let Some(what) = appendonly::first_violation(&a, &b) {
            return Ok(Some((path.clone(), what)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::Resolvers;
    use std::path::{Path, PathBuf};

    fn rules() -> Combine {
        Combine {
            enabled: true,
            ..Default::default()
        }
    }

    fn facts() -> Facts {
        Facts {
            eligible: 8,
            oldest_wait: Duration::from_secs(2 * 3600),
            planned_batches: 4,
            since_dissolve: None,
        }
    }

    #[test]
    fn all_conditions_together_are_backed_up() {
        let why = backed_up(&rules(), &facts()).unwrap();
        assert_eq!(
            why,
            "8 tasks wait, the oldest 2h00m, and the normal plan needs 4 batches"
        );
    }

    #[test]
    fn no_condition_is_enough_alone() {
        for f in [
            Facts {
                eligible: 7,
                ..facts()
            },
            Facts {
                oldest_wait: Duration::from_secs(2 * 3600 - 1),
                ..facts()
            },
            Facts {
                planned_batches: 3,
                ..facts()
            },
        ] {
            assert_eq!(backed_up(&rules(), &f), None, "{f:?}");
        }
        assert_eq!(backed_up(&Combine::default(), &facts()), None, "off");
    }

    #[test]
    fn a_dissolve_holds_for_the_cooldown() {
        let at = |s| Facts {
            since_dissolve: Some(Duration::from_secs(s)),
            ..facts()
        };
        assert_eq!(backed_up(&rules(), &at(6 * 3600 - 1)), None);
        assert!(backed_up(&rules(), &at(6 * 3600)).is_some());
    }

    fn sh(cwd: &Path, args: &[&str]) -> String {
        git::run(cwd, args)
            .unwrap_or_else(|e| panic!("{e}"))
            .trim()
            .to_string()
    }

    struct Repo {
        dir: tempfile::TempDir,
        base: String,
        known: Resolvers,
    }

    impl Repo {
        fn new() -> Repo {
            let dir = tempfile::tempdir().unwrap();
            let r = dir.path().join("r");
            std::fs::create_dir(&r).unwrap();
            sh(&r, &["init", "-q", "-b", "main"]);
            sh(&r, &["config", "user.email", "t@example.com"]);
            sh(&r, &["config", "user.name", "t"]);
            std::fs::write(r.join("a.txt"), "1\n2\n3\n").unwrap();
            std::fs::write(r.join("list"), "a\nm\n").unwrap();
            sh(&r, &["add", "-A"]);
            sh(&r, &["commit", "-q", "-m", "base"]);
            let base = sh(&r, &["rev-parse", "HEAD"]);
            Repo {
                dir,
                base,
                known: Resolvers {
                    append_lines: vec!["list".into()],
                    ..Default::default()
                },
            }
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("r")
        }

        fn task(&self, id: u64, file: &str, body: &str) -> BatchTask {
            let r = self.path();
            let branch = format!("t{id}");
            sh(&r, &["checkout", "-q", "-b", &branch, &self.base]);
            std::fs::write(r.join(file), body).unwrap();
            sh(&r, &["add", "-A"]);
            sh(&r, &["commit", "-q", "-m", &branch]);
            let head = sh(&r, &["rev-parse", "HEAD"]);
            sh(&r, &["checkout", "-q", "main"]);
            BatchTask {
                id,
                branch,
                head,
                removes: vec![],
            }
        }

        fn pick(&self, tasks: &[BatchTask], append_only: &[String], max: usize) -> Picked {
            let repo = self.path();
            let wt = self.dir.path().join("pick-wt");
            let batch = Batch {
                repo: &repo,
                int_wt: &wt,
                int_branch: "mason/pick",
                base: "main",
                remote: None,
                resolver: None,
                json_union: &[],
                known: &self.known,
                agent: None,
                check: None,
                max_fold: 1,
                push_backoff: &[],
            };
            let out = pick(&batch, &self.base, tasks, append_only, max).unwrap();
            assert!(!wt.exists(), "the scratch worktree is removed");
            out
        }
    }

    fn why(p: &Picked, id: u64) -> &str {
        &p.left_out.iter().find(|(t, _)| *t == id).unwrap().1
    }

    #[test]
    fn a_clean_chain_is_picked_whole() {
        let r = Repo::new();
        let tasks = [
            r.task(1, "one", "1"),
            r.task(2, "two", "2"),
            r.task(3, "a.txt", "0\n1\n2\n3\n"),
        ];
        let p = r.pick(&tasks, &[], 20);
        assert_eq!((p.members, p.left_out), (vec![1, 2, 3], vec![]));
    }

    #[test]
    fn a_task_conflicting_only_with_an_earlier_member_is_left_out() {
        let r = Repo::new();
        // Each merges onto the base; the second conflicts with what the first made.
        let tasks = [
            r.task(1, "a.txt", "one\n2\n3\n"),
            r.task(2, "a.txt", "two\n2\n3\n"),
            r.task(3, "three", "3"),
        ];
        let p = r.pick(&tasks, &[], 20);
        assert_eq!(p.members, [1, 3]);
        assert_eq!(why(&p, 2), "conflicts in a.txt");
        assert_eq!(r.pick(&tasks[1..], &[], 20).members, [2, 3]);
    }

    #[test]
    fn a_conflict_a_known_resolver_settles_keeps_the_task_in() {
        let r = Repo::new();
        let tasks = [
            r.task(1, "list", "a\nm\nb\n"),
            r.task(2, "list", "a\nm\nc\n"),
            r.task(3, "three", "3"),
        ];
        let p = r.pick(&tasks, &[], 20);
        assert_eq!((p.members, p.left_out), (vec![1, 2, 3], vec![]));
    }

    #[test]
    fn a_rewrite_of_an_append_only_file_is_left_out() {
        let r = Repo::new();
        let tasks = [
            r.task(1, "a.txt", "1\n2\n3\n4\n"),
            r.task(2, "a.txt", "0\n1\n2\n3\n"),
        ];
        let p = r.pick(&tasks, &["a.txt".to_string()], 20);
        assert_eq!(p.members, [1]);
        assert!(
            why(&p, 2).starts_with("rewrites the append-only file a.txt"),
            "{p:?}"
        );
    }

    #[test]
    fn the_size_cap_leaves_the_rest_waiting() {
        let r = Repo::new();
        let tasks: Vec<BatchTask> = (1..=4).map(|i| r.task(i, &format!("f{i}"), "x")).collect();
        let p = r.pick(&tasks, &[], 2);
        assert_eq!(p.members, [1, 2]);
        assert_eq!(why(&p, 4), "over the size cap of 2 tasks");
    }
}
