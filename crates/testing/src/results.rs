// SPDX-License-Identifier: GPL-3.0-or-later

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail(String),
    /// Not executed: skipped, ignored, pending.
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    pub name: String,
    pub status: Status,
    /// How long it took, when the parser could read that (libtest's `--report-time`).
    pub ms: Option<u64>,
    /// A pass that was answered from elsewhere (an earlier run's cache, another suite's run), so
    /// nothing executed for it in this run. It is listed but never counts as executed or passed.
    pub credited: bool,
}

impl Case {
    pub fn pass(name: impl Into<String>) -> Case {
        Case {
            name: name.into(),
            status: Status::Pass,
            ms: None,
            credited: false,
        }
    }
    pub fn fail(name: impl Into<String>, why: impl Into<String>) -> Case {
        Case {
            name: name.into(),
            status: Status::Fail(why.into()),
            ms: None,
            credited: false,
        }
    }
    /// This case marked as credited: a pass nothing ran for.
    pub fn credited(mut self) -> Case {
        self.credited = true;
        self
    }
    pub fn skip(name: impl Into<String>) -> Case {
        Case {
            name: name.into(),
            status: Status::Skip,
            ms: None,
            credited: false,
        }
    }
}

/// What a parser found in a run's output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Results {
    pub cases: Vec<Case>,
    /// Tests that failed only because they waited out their patience for a test world. Each is
    /// also in `cases` as a skipped case (it did not run, so it is never a failure); this keeps
    /// what held the worlds. The holder that hung is a failed case of its own.
    pub starved: Vec<Starved>,
    /// Test executables that did not finish (#3979): their named failures do not say what
    /// became of the rest of their tests.
    pub broken: Vec<Broken>,
}

/// A test executable that was killed or crashed, or whose section of the output ends with no
/// `test result:` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Broken {
    pub exe: String,
    pub why: String,
    /// The tests the output shows as still running and never reported.
    pub tests: Vec<String>,
}

/// A test that never got a test world: not a failure, and not proof either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Starved {
    pub name: String,
    /// The tests that held the worlds while it waited.
    pub holders: Vec<String>,
}

impl Results {
    pub fn new(cases: Vec<Case>) -> Results {
        Results {
            cases,
            starved: vec![],
            broken: vec![],
        }
    }

    /// Each test's own time, for the store's `test_times` (s634): the cases whose output carried
    /// one. A world-slot wait was already taken off by the parser, so this is the test's work and
    /// not its queueing; a test with no time in the output is left out.
    /// These results with the tests that starved for a world noted.
    pub fn with_starved(mut self, starved: Vec<Starved>) -> Results {
        self.starved = starved;
        self
    }

    pub fn with_broken(mut self, broken: Vec<Broken>) -> Results {
        self.broken = broken;
        self
    }

    /// What the named failures do not explain, one line each: executables that did not finish
    /// and tests that starved for a world (#3979).
    pub fn unexplained(&self) -> Vec<String> {
        let broken = self.broken.iter().map(|b| format!("`{}` {}", b.exe, b.why));
        let starved = self
            .starved
            .iter()
            .map(|s| format!("`{}` starved for a test world", s.name));
        broken.chain(starved).collect()
    }

    /// The tests that were asked for and are known never to have reported.
    pub fn not_finished(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .broken
            .iter()
            .flat_map(|b| b.tests.iter().cloned())
            .chain(self.starved.iter().map(|s| s.name.clone()))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// The suite note for starved tests, or none when none starved.
    pub fn starved_note(&self) -> Option<String> {
        self.starved.first()?;
        let mut holders: Vec<&str> = self
            .starved
            .iter()
            .flat_map(|s| s.holders.iter().map(String::as_str))
            .collect();
        holders.sort();
        holders.dedup();
        let by = if holders.is_empty() {
            "unknown".to_string()
        } else {
            holders.join(", ")
        };
        Some(format!(
            "{} tests starved for a test world by {by}; rerun",
            self.starved.len()
        ))
    }

    pub fn test_times(&self) -> Vec<(String, u64)> {
        self.cases
            .iter()
            .filter_map(|c| c.ms.map(|ms| (c.name.clone(), ms)))
            .collect()
    }

    /// The cases that ran and carried no time.
    pub fn untimed(&self) -> Vec<String> {
        self.cases
            .iter()
            .filter(|c| c.ms.is_none() && c.status != Status::Skip && !c.credited)
            .map(|c| c.name.clone())
            .collect()
    }

    /// Cases that actually ran. A skipped test proves nothing, and a credited pass was not run
    /// here.
    pub fn executed(&self) -> usize {
        self.cases
            .iter()
            .filter(|c| c.status != Status::Skip && !c.credited)
            .count()
    }

    /// Passes that ran here; credited ones are left out.
    pub fn passed(&self) -> usize {
        self.cases
            .iter()
            .filter(|c| c.status == Status::Pass && !c.credited)
            .count()
    }

    /// Passes answered from elsewhere (`credit_regex`): listed, never counted as executed.
    pub fn credited(&self) -> usize {
        self.cases.iter().filter(|c| c.credited).count()
    }

    pub fn skipped(&self) -> usize {
        self.cases
            .iter()
            .filter(|c| c.status == Status::Skip)
            .count()
    }

    pub fn failures(&self) -> Vec<&Case> {
        self.cases
            .iter()
            .filter(|c| matches!(c.status, Status::Fail(_)))
            .collect()
    }

    pub fn failed_names(&self) -> Vec<String> {
        self.failures().iter().map(|c| c.name.clone()).collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.cases.iter().map(|c| c.name.clone()).collect()
    }
}
