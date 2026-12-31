// SPDX-License-Identifier: GPL-3.0-or-later

//! What a task's checks are doing outside the broker (#4812, docs/stages/s4826.md): how many
//! commands they are in, and which waits they are in that no broker request stands for. With the
//! broker's own view this tells a check that waits from one that nothing will ever start
//! ([`crate::longwait::Standing::Nothing`]). It does no I/O.

use crate::daemon::now_ms;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Act {
    commands: u32,
    next: u64,
    waits: BTreeMap<u64, &'static str>,
    /// When the check in hand first started a command.
    first_ms: Option<u64>,
}

/// What [`Book::look`] sees.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// A command is out: more calls into one than named waits (a wait for a node is inside one).
    pub running: bool,
    /// The oldest named wait.
    pub waiting: Option<&'static str>,
    pub first_ms: Option<u64>,
}

/// The activity of each task's checks.
#[derive(Default)]
pub struct Book(Mutex<HashMap<u64, Act>>);

/// One command or wait, until dropped.
pub struct Guard {
    book: Arc<Book>,
    task: u64,
    /// `None`: a command.
    wait: Option<u64>,
}

impl Book {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Act>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new check of `task` begins: it has started no command.
    pub fn begin(&self, task: u64) {
        if let Some(a) = self.lock().get_mut(&task) {
            a.first_ms = None;
        }
    }

    /// A command of `task`'s check is out (on this Mac, a node or GitHub).
    pub fn command(self: &Arc<Self>, task: u64) -> Guard {
        let mut g = self.lock();
        let a = g.entry(task).or_default();
        a.commands += 1;
        a.first_ms.get_or_insert_with(now_ms);
        Guard {
            book: self.clone(),
            task,
            wait: None,
        }
    }

    /// `task`'s check waits `on` something that is not a request in the broker.
    pub fn wait(self: &Arc<Self>, task: u64, on: &'static str) -> Guard {
        let mut g = self.lock();
        let a = g.entry(task).or_default();
        a.next += 1;
        let id = a.next;
        a.waits.insert(id, on);
        Guard {
            book: self.clone(),
            task,
            wait: Some(id),
        }
    }

    pub fn look(&self, task: u64) -> Look {
        let g = self.lock();
        let Some(a) = g.get(&task) else {
            return Look::default();
        };
        Look {
            running: a.commands as usize > a.waits.len(),
            waiting: a.waits.values().next().copied(),
            first_ms: a.first_ms,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let mut g = self.book.lock();
        if let Some(a) = g.get_mut(&self.task) {
            match self.wait {
                None => a.commands = a.commands.saturating_sub(1),
                Some(id) => {
                    a.waits.remove(&id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_waiting_for_a_node_is_not_running() {
        let b = Arc::new(Book::default());
        assert_eq!(b.look(1), Look::default());
        let call = b.command(1);
        assert!(b.look(1).running);
        let node = b.wait(1, "a node");
        assert!(!b.look(1).running);
        assert_eq!(b.look(1).waiting, Some("a node"));
        drop(node);
        assert!(b.look(1).running);
        drop(call);
        assert!(!b.look(1).running && b.look(1).first_ms.is_some());
        b.begin(1);
        assert_eq!(b.look(1).first_ms, None);
    }
}
