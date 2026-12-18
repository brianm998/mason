// SPDX-License-Identifier: GPL-3.0-or-later

//! The health of one project, as the Project view's card shows it (decision 2889).
//!
//! One pure function over facts the daemon already has. The rules run worst first and the
//! first that holds names the line; the level is the worst level that holds. No I/O.

/// How bad it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Warn,
    Error,
}

impl Level {
    /// The wire name: `ok`, `warn` or `error`.
    pub fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// What the daemon knows about one project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Tasks in `failed`.
    pub failed: u32,
    /// Tasks that are stuck (`needs_attention`).
    pub stuck: u32,
    /// Landing batches that are red now.
    pub red_batches: u32,
    /// The base branch's CI is red.
    pub red_base: bool,
    /// A develop freeze is on, with its reason (empty text when none given).
    pub frozen: Option<String>,
    /// The latest release build failed.
    pub release_failed: bool,
    /// Every reason landing is held (`ProjectLanding.holds`).
    pub holds: Vec<String>,
    /// The masond update drain holds landing.
    pub drain_hold: bool,
    /// A testing pause is on.
    pub testing_pause: bool,
    /// Tests known red (debt).
    pub known_red: u32,
    /// Tasks past their typical time (the `slow` flag).
    pub slow: u32,
    /// A release waits on the owner.
    pub release_waits: bool,
}

/// The verdict: level, one sentence naming the worst thing, and where to look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    pub level: Level,
    pub line: String,
    pub open: String,
}

fn plural(n: u32, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn h(level: Level, line: String, open: &str) -> Health {
    Health {
        level,
        line,
        open: open.into(),
    }
}

/// The rules, worst first.
///
/// error: failed tasks, stuck tasks, a red landing batch, a red base, a develop freeze, a failed
/// release build. warn: landing held, the update drain, a testing pause, known-red debt, slow
/// tasks, a release waiting on the owner. Otherwise ok, with an empty line.
pub fn health(f: &Facts) -> Health {
    if let Some(reason) = &f.frozen {
        let line = if reason.is_empty() {
            "Develop is frozen".to_string()
        } else {
            format!("Develop is frozen: {reason}")
        };
        return h(Level::Error, line, "mason://landing");
    }
    if f.red_base {
        return h(
            Level::Error,
            "The base branch is red".into(),
            "mason://landing",
        );
    }
    if f.red_batches > 0 {
        return h(
            Level::Error,
            format!(
                "{} red",
                plural(f.red_batches, "landing batch is", "landing batches are")
            ),
            "mason://landing",
        );
    }
    if f.failed > 0 {
        return h(
            Level::Error,
            format!("{} failed", plural(f.failed, "task", "tasks")),
            "mason://section/failed",
        );
    }
    if f.stuck > 0 {
        return h(
            Level::Error,
            format!("{} stuck", plural(f.stuck, "task is", "tasks are")),
            "mason://section/needs_attention",
        );
    }
    if f.release_failed {
        return h(
            Level::Error,
            "The latest release build failed".into(),
            "mason://releases",
        );
    }
    if let Some(first) = f.holds.first() {
        return h(
            Level::Warn,
            format!("Landing is held: {first}"),
            "mason://landing",
        );
    }
    if f.drain_hold {
        return h(
            Level::Warn,
            "Landing is held for the masond update".into(),
            "mason://landing",
        );
    }
    if f.testing_pause {
        return h(
            Level::Warn,
            "A testing pause is on".into(),
            "mason://landing",
        );
    }
    if f.known_red > 0 {
        return h(
            Level::Warn,
            format!("{} known red", plural(f.known_red, "test is", "tests are")),
            "mason://landing",
        );
    }
    if f.slow > 0 {
        return h(
            Level::Warn,
            format!(
                "{} waiting longer than usual",
                plural(f.slow, "task is", "tasks are")
            ),
            "mason://home",
        );
    }
    if f.release_waits {
        return h(
            Level::Warn,
            "A release waits for you".into(),
            "mason://releases",
        );
    }
    h(Level::Ok, String::new(), "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(f: impl FnOnce(&mut Facts)) -> Health {
        let mut x = Facts::default();
        f(&mut x);
        health(&x)
    }

    #[test]
    fn nothing_is_ok() {
        let v = with(|_| {});
        assert_eq!(v.level, Level::Ok);
        assert!(v.line.is_empty() && v.open.is_empty());
    }

    #[test]
    fn a_failed_task_is_an_error() {
        let v = with(|f| f.failed = 2);
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "2 tasks failed");
        assert_eq!(v.open, "mason://section/failed");
    }

    #[test]
    fn a_stuck_task_is_an_error() {
        let v = with(|f| f.stuck = 1);
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "1 task is stuck");
    }

    #[test]
    fn a_red_landing_batch_is_an_error() {
        let v = with(|f| f.red_batches = 1);
        assert_eq!(v.level, Level::Error);
        assert!(v.line.contains("landing batch is red"), "{}", v.line);
        assert_eq!(v.open, "mason://landing");
    }

    #[test]
    fn a_red_base_and_a_freeze_are_errors() {
        assert_eq!(with(|f| f.red_base = true).level, Level::Error);
        let v = with(|f| f.frozen = Some("CI red".into()));
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "Develop is frozen: CI red");
    }

    #[test]
    fn a_failed_release_is_an_error() {
        let v = with(|f| f.release_failed = true);
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.open, "mason://releases");
    }

    #[test]
    fn a_testing_pause_is_a_warning() {
        let v = with(|f| f.testing_pause = true);
        assert_eq!(v.level, Level::Warn);
        assert!(v.line.contains("testing pause"));
    }

    #[test]
    fn a_held_landing_is_a_warning_naming_the_hold() {
        let v = with(|f| f.holds = vec!["paused".into(), "batch cap".into()]);
        assert_eq!(v.level, Level::Warn);
        assert_eq!(v.line, "Landing is held: paused");
    }

    #[test]
    fn debt_slow_tasks_and_a_waiting_release_warn() {
        assert_eq!(with(|f| f.known_red = 3).level, Level::Warn);
        assert_eq!(with(|f| f.slow = 1).level, Level::Warn);
        assert_eq!(with(|f| f.release_waits = true).level, Level::Warn);
        assert_eq!(with(|f| f.drain_hold = true).level, Level::Warn);
    }

    #[test]
    fn the_worst_rule_wins_and_the_line_names_it() {
        let v = with(|f| {
            f.failed = 1;
            f.testing_pause = true;
            f.holds = vec!["paused".into()];
            f.slow = 4;
        });
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "1 task failed");
        let v = with(|f| {
            f.frozen = Some(String::new());
            f.failed = 1;
        });
        assert_eq!(v.line, "Develop is frozen");
    }
}
