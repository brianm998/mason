// SPDX-License-Identifier: GPL-3.0-or-later

//! The one nightly release scheduler's ordering and start rules (task 4290, decision 4034):
//! which train goes first, whether to wait for a ticket about to land, and whether the night
//! still has room. [`plan`] reads an [`Input`] and answers with one entry per train that has
//! something to build. Nothing is ever cancelled by these rules.
//!
//! Pure: no I/O and no clock. Times are UTC ms; the local zone is an offset in minutes.
//! [`crate::release_auto`] judges one train alone and is not used here.

use std::cmp::Reverse;
use std::collections::BTreeMap;

const MIN_MS: u64 = 60_000;
const DAY_MS: u64 = 24 * 60 * MIN_MS;
/// The build length assumed when a train's usual one is unknown.
pub const DEFAULT_BUILD_MS: u64 = 60 * MIN_MS;
/// The score one day without a ready build is worth, in tickets.
pub const SCORE_PER_DAY: u64 = 10;
/// After this many nights skipped for a busy pipeline, the next does not wait for it.
pub const BUSY_NIGHTS_MAX: u32 = 2;
/// The platform whose free runners decide whether a second release may start.
pub const MACOS: &str = "macos";
/// In [`Room::free`] and [`Room::limits`]: the account's whole runner pool, which every job
/// takes from, macOS ones included.
pub const ALL: &str = "all";

/// Runner counts by platform (`"macos"`, `"linux"`). A platform that is absent is unknown.
pub type Runners = BTreeMap<String, u32>;

/// The hours releases may start in, local time, as minutes after midnight. An end at or before
/// the start is on the next day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub start_min: u32,
    pub end_min: u32,
}

impl Default for Window {
    fn default() -> Window {
        Window {
            start_min: 23 * 60,
            end_min: 5 * 60,
        }
    }
}

/// One night's window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Night {
    /// The local day (days since 1970-01-01) on which the window opens.
    pub day: i64,
    pub start_ms: u64,
    /// The first moment after the window.
    pub end_ms: u64,
}

impl Night {
    pub fn contains(&self, now: u64) -> bool {
        (self.start_ms..self.end_ms).contains(&now)
    }
}

impl Window {
    /// The night `now` belongs to: the one whose window holds it, else the next to open.
    pub fn night(&self, now: u64, tz_min: i32) -> Night {
        let day_ms = DAY_MS as i64;
        let off = i64::from(tz_min) * MIN_MS as i64;
        let start = i64::from(self.start_min) * MIN_MS as i64;
        let len = match (i64::from(self.end_min) * MIN_MS as i64 - start).rem_euclid(day_ms) {
            0 => day_ms,
            len => len,
        };
        let local = now as i64 + off;
        let mut day = (local - start).div_euclid(day_ms);
        if local >= day * day_ms + start + len {
            day += 1;
        }
        let open = day * day_ms + start - off;
        Night {
            day,
            start_ms: open.max(0) as u64,
            end_ms: (open + len).max(0) as u64,
        }
    }
}

/// What the owner asked of a train for the night.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Request {
    #[default]
    None,
    /// Build it first; the number is its place among such requests, lowest first.
    First(u32),
    /// Do not build it tonight.
    Skip,
}

/// One release train as the night sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidate {
    pub project: String,
    pub train: String,
    /// Higher goes first.
    pub priority: i32,
    pub request: Request,
    /// Tickets landed since the last ready build; with none the train is left out.
    pub tickets: u64,
    /// Age of the last ready build; `None` when the train has none.
    pub ready_age_ms: Option<u64>,
    /// When a ticket of the project is expected to land.
    pub ticket_due_ms: Option<u64>,
    /// The task behind the estimate, when known.
    pub ticket_id: Option<u64>,
    /// How long a build usually takes; [`DEFAULT_BUILD_MS`] when unknown.
    pub usual_ms: Option<u64>,
    /// The runners a build takes; `None` when unknown.
    pub needs: Option<Runners>,
    /// Why the train must not build.
    pub hold: Option<String>,
    /// It is not tried again before this time.
    pub not_before_ms: Option<u64>,
    /// Nights already skipped because the pipeline was busy, since its last build.
    pub busy_nights: u32,
    /// Why the pipeline is too busy for this train now; `None` when it is not.
    pub busy: Option<String>,
    /// It failed repeatedly: it goes after every other train that has no request.
    pub go_last: bool,
}

/// A release running now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Running {
    pub project: String,
    pub train: String,
    /// The owner started it; otherwise it started by itself.
    pub owners: bool,
    pub needs: Option<Runners>,
}

/// What there is room for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Room {
    pub running: Vec<Running>,
    /// Free runners now: [`MACOS`] and [`ALL`].
    pub free: Runners,
    /// How many the account allows at once, by the same names; for the reason of a wait.
    pub limits: Runners,
    /// Why the free runners are unknown, to be said; `free` is then empty.
    pub unknown: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub now: u64,
    /// Local offset from UTC, minutes.
    pub tz_min: i32,
    pub window: Window,
    pub candidates: Vec<Candidate>,
    pub room: Room,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    /// Not yet; `until_ms` is when it is looked at again at the latest, when that is known.
    Wait {
        until_ms: Option<u64>,
    },
    /// Not tonight.
    Skip,
    /// It already has tonight's build.
    Done,
}

impl Default for Action {
    fn default() -> Action {
        Action::Wait { until_ms: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub project: String,
    pub train: String,
    pub action: Action,
    /// One plain sentence.
    pub why: String,
    /// It is skipped because the pipeline was still busy at its last safe start.
    pub busy_skip: bool,
    /// The latest it may start so that it, and the trains after it, end inside the window;
    /// `None` for a train that will not build.
    pub latest_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub night: Night,
    /// In the order the trains go.
    pub entries: Vec<Entry>,
}

fn length(c: &Candidate) -> u64 {
    c.usual_ms.unwrap_or(DEFAULT_BUILD_MS)
}

/// The latest a build of `c` alone may start and still end inside the window; `None` when it
/// is longer than the window.
fn safe_start(c: &Candidate, night: &Night) -> Option<u64> {
    night
        .end_ms
        .checked_sub(length(c))
        .filter(|at| *at >= night.start_ms)
}

fn expects_ticket(c: &Candidate, night: &Night) -> bool {
    matches!((c.ticket_due_ms, safe_start(c, night)), (Some(due), Some(at)) if due < at)
}

fn score(c: &Candidate) -> u64 {
    let age = c.ready_age_ms.unwrap_or(0);
    c.tickets
        .saturating_add(age.saturating_mul(SCORE_PER_DAY) / DAY_MS)
}

fn order<'a>(candidates: &'a [Candidate], night: &Night) -> Vec<&'a Candidate> {
    let mut list: Vec<&Candidate> = candidates.iter().filter(|c| c.tickets > 0).collect();
    list.sort_by_key(|c| {
        let group = match c.request {
            Request::First(place) => (0, place),
            _ if c.go_last => (2, 0),
            _ => (1, 0),
        };
        (
            group,
            Reverse(c.priority),
            expects_ticket(c, night),
            Reverse(score(c)),
            &c.project,
            &c.train,
        )
    });
    list
}

fn is_running(c: &Candidate, room: &Room) -> bool {
    room.running
        .iter()
        .any(|r| r.project == c.project && r.train == c.train)
}

/// The answer that does not depend on the time of night or on room.
fn settled(c: &Candidate, night: &Night, input: &Input) -> Option<(Action, String)> {
    if c.request == Request::Skip {
        return Some((Action::Skip, "The owner asked to skip it tonight.".into()));
    }
    if let Some(why) = &c.hold {
        return Some((Action::Skip, format!("It is held: {why}.")));
    }
    if c.ready_age_ms
        .is_some_and(|age| input.now.saturating_sub(age) >= night.start_ms)
    {
        return Some((Action::Done, "It already has a build from tonight.".into()));
    }
    if is_running(c, &input.room) {
        return Some((Action::default(), "Its release is running.".into()));
    }
    None
}

/// When each train still to build must start so that all of them, one after another in their
/// order, end with the window. Indexed as `list`; `None` for a train that will not build.
fn stacked(list: &[&Candidate], night: &Night, input: &Input) -> Vec<Option<u64>> {
    let mut end = night.end_ms;
    let mut at = vec![None; list.len()];
    for (i, c) in list.iter().enumerate().rev() {
        let Some(alone) = safe_start(c, night) else {
            continue;
        };
        let earliest = input.now.max(c.not_before_ms.unwrap_or(0));
        if settled(c, night, input).is_none() && earliest <= alone {
            end = end.saturating_sub(length(c));
            at[i] = Some(end);
        }
    }
    at
}

/// Is there room for a release that needs `needs`, beside what runs and what starts already?
fn room_for(room: &Room, starting: &[Option<&Runners>], needs: Option<&Runners>) -> bool {
    match room.running.len() + starting.len() {
        0 => true,
        1 => {
            // A running release holds its runners already; one about to start does not yet.
            let (other, taken) = match starting.first() {
                Some(other) => (*other, true),
                None => (room.running[0].needs.as_ref(), false),
            };
            let (Some(other), Some(needs), Some(free)) = (other, needs, room.free.get(MACOS))
            else {
                return false;
            };
            let mac = |r: &Runners| r.get(MACOS).copied().unwrap_or(0);
            let also = if taken { mac(other) } else { 0 };
            mac(needs).saturating_add(also) <= *free
        }
        _ => false,
    }
}

/// Why the runners a build of `needs` takes are not free beside what starts already; `None`
/// when they are, or when the need or the free count is unknown.
fn short_of(room: &Room, starting: &[Option<&Runners>], needs: Option<&Runners>) -> Option<String> {
    let needs = needs?;
    let mac = |r: &Runners| r.get(MACOS).copied().unwrap_or(0);
    let all = |r: &Runners| r.values().fold(0u32, |a, n| a.saturating_add(*n));
    let count = |pool: &str, r: &Runners| if pool == MACOS { mac(r) } else { all(r) };
    [(MACOS, "macOS runners"), (ALL, "runners")]
        .into_iter()
        .find_map(|(pool, name)| {
            let free = *room.free.get(pool)?;
            let taken = starting.iter().flatten().map(|r| count(pool, r)).sum();
            let free = free.saturating_sub(taken);
            let need = count(pool, needs);
            let limit = room.limits.get(pool).copied().unwrap_or(free);
            let used = limit.saturating_sub(free);
            (need > free)
                .then(|| format!("waits for {name}: {used} of {limit} in use, needs {need}"))
        })
}

fn clock(ms: u64, tz_min: i32) -> String {
    let m = (ms as i64 + i64::from(tz_min) * MIN_MS as i64).div_euclid(MIN_MS as i64);
    let m = m.rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// A train ahead that waits for its ticket, and whose slot must be left free.
struct Waiter<'a> {
    project: &'a str,
    at: u64,
    needs: Option<&'a Runners>,
}

/// The night's ordered list with what each train does now.
pub fn plan(input: &Input) -> Plan {
    let night = input.window.night(input.now, input.tz_min);
    let list = order(&input.candidates, &night);
    let slots = stacked(&list, &night, input);
    let owners = input.room.running.iter().any(|r| r.owners);
    let mut starting: Vec<Option<&Runners>> = Vec::new();
    let mut waiters: Vec<Waiter> = Vec::new();
    let mut entries = Vec::with_capacity(list.len());
    for (c, slot) in list.iter().zip(slots) {
        let first = matches!(c.request, Request::First(_));
        let wait = |until_ms, why: String| (Action::Wait { until_ms }, why);
        let at = |ms| clock(ms, input.tz_min);
        let busy = c
            .busy
            .as_deref()
            .filter(|_| !first && c.busy_nights < BUSY_NIGHTS_MAX);
        let mut busy_skip = false;
        let (action, why) = if let Some(answer) = settled(c, &night, input) {
            answer
        } else if let Some(alone) = safe_start(c, &night) {
            let not_before = c.not_before_ms.filter(|t| *t > input.now);
            let short = short_of(&input.room, &starting, c.needs.as_ref());
            let carried = |short: &str| {
                (
                    Action::Skip,
                    format!("It is carried to the next night: it {short}."),
                )
            };
            if !night.contains(input.now) {
                wait(
                    Some(night.start_ms),
                    format!("The night's window opens at {}.", at(night.start_ms)),
                )
            } else if let Some(busy) = busy.filter(|_| input.now >= alone) {
                busy_skip = true;
                (
                    Action::Skip,
                    format!(
                        "It is carried to the next night: the pipeline was still busy at the \
                         last safe start ({busy})."
                    ),
                )
            } else if let Some(s) = short.as_deref().filter(|_| input.now > alone) {
                carried(s)
            } else if input.now > alone {
                (
                    Action::Skip,
                    format!("It is too late tonight: the last start was {}.", at(alone)),
                )
            } else if let Some(t) = not_before.filter(|t| *t > alone) {
                (
                    Action::Skip,
                    format!("It is not tried again before {}.", at(t)),
                )
            } else if let Some(t) = not_before {
                wait(Some(t), format!("It is not tried again before {}.", at(t)))
            } else if let Some(slot) =
                slot.filter(|s| !first && expects_ticket(c, &night) && input.now < *s)
            {
                waiters.push(Waiter {
                    project: &c.project,
                    at: slot,
                    needs: c.needs.as_ref(),
                });
                wait(
                    Some(slot),
                    match (c.ticket_id, c.ticket_due_ms) {
                        (Some(id), Some(due)) => format!(
                            "It waits for #{id}, expected about {}; starts by {} at the latest.",
                            at(due),
                            at(slot)
                        ),
                        _ => format!(
                            "It waits for a ticket about to land, until {} at the latest.",
                            at(slot)
                        ),
                    },
                )
            } else if let Some(busy) = busy {
                // After the wait for a ticket: once that ends, this is judged as it is then.
                wait(None, format!("waits: {busy}"))
            } else if owners {
                wait(None, "A release of the owner's is running.".into())
            } else if let Some(s) = short.as_deref() {
                if input.now >= alone {
                    carried(s)
                } else {
                    wait(None, format!("It {s}."))
                }
            } else if !room_for(&input.room, &starting, c.needs.as_ref()) {
                let why = match &input.room.unknown {
                    Some(u) => {
                        format!(
                            "The runner counts are unknown ({u}), so one release runs at a time."
                        )
                    }
                    None => {
                        "Another release is running and there is no known room for a second.".into()
                    }
                };
                wait(None, why)
            } else if let Some(w) = waiters.iter().find(|w| {
                let mut beside = starting.clone();
                beside.push(w.needs);
                input.now.saturating_add(length(c)) > w.at
                    && !room_for(&input.room, &beside, c.needs.as_ref())
            }) {
                wait(
                    Some(w.at),
                    format!("The slot at {} is kept for {}.", at(w.at), w.project),
                )
            } else {
                starting.push(c.needs.as_ref());
                (Action::Start, "It is its turn and there is room.".into())
            }
        } else {
            (
                Action::Skip,
                "Its build is longer than the night's window.".into(),
            )
        };
        entries.push(Entry {
            project: c.project.clone(),
            train: c.train.clone(),
            action,
            why,
            busy_skip,
            latest_ms: slot,
        });
    }
    Plan { night, entries }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 60 * MIN_MS;
    // A midnight, UTC; the zone is UTC unless a test says otherwise.
    const D0: u64 = 20_000 * DAY_MS;
    const OPEN: u64 = D0 - HOUR;
    const END: u64 = D0 + 5 * HOUR;

    fn train(project: &str, tickets: u64) -> Candidate {
        Candidate {
            project: project.into(),
            train: "app".into(),
            tickets,
            ready_age_ms: Some(2 * DAY_MS),
            ..Default::default()
        }
    }
    fn expecting(project: &str, tickets: u64, due: u64) -> Candidate {
        Candidate {
            ticket_due_ms: Some(due),
            ..train(project, tickets)
        }
    }
    fn input(now: u64, candidates: Vec<Candidate>) -> Input {
        Input {
            now,
            candidates,
            ..Default::default()
        }
    }
    fn names(p: &Plan) -> Vec<&str> {
        p.entries.iter().map(|e| e.project.as_str()).collect()
    }
    fn actions(i: &Input) -> Vec<Action> {
        plan(i).entries.iter().map(|e| e.action).collect()
    }
    const HELD: Action = Action::Wait { until_ms: None };
    fn until(t: u64) -> Action {
        Action::Wait { until_ms: Some(t) }
    }
    fn mac(n: u32) -> Runners {
        Runners::from([(MACOS.to_string(), n)])
    }

    #[test]
    fn order_follows_requests_priority_landing_soon_then_score() {
        let days = |tenths: u64| Some(tenths * DAY_MS / 10);
        let due = D0 + HOUR;
        let mut i = input(
            D0,
            vec![
                Candidate {
                    ready_age_ms: days(15),
                    ..expecting("mason", 101, due)
                },
                train("reelvault", 0),
                Candidate {
                    ready_age_ms: days(67),
                    ..expecting("star", 170, due)
                },
                Candidate {
                    ready_age_ms: days(49),
                    ..train("djukebox", 85)
                },
            ],
        );
        assert_eq!(names(&plan(&i)), ["djukebox", "star", "mason"]);
        assert_eq!(
            actions(&i),
            [Action::Start, until(D0 + 3 * HOUR), until(D0 + 4 * HOUR)]
        );
        // Score decides among trains that expect nothing: 237, 134, 116.
        for c in &mut i.candidates {
            c.ticket_due_ms = None;
        }
        assert_eq!(names(&plan(&i)), ["star", "djukebox", "mason"]);
        // Priority beats landing soon and score.
        i.candidates[0].priority = 1;
        i.candidates[0].ticket_due_ms = Some(due);
        assert_eq!(names(&plan(&i)), ["mason", "star", "djukebox"]);
        // Going last beats priority; a request beats everything, in the requests' order.
        i.candidates[0].go_last = true;
        assert_eq!(names(&plan(&i)), ["star", "djukebox", "mason"]);
        i.candidates[0].request = Request::First(2);
        i.candidates[3].request = Request::First(1);
        assert_eq!(names(&plan(&i)), ["djukebox", "mason", "star"]);
    }

    #[test]
    fn a_waiting_train_starts_at_its_last_safe_start_and_two_do_not_share_it() {
        let due = D0 + 3 * HOUR + 30 * MIN_MS;
        let mut i = input(D0, vec![expecting("a", 20, due), expecting("b", 10, due)]);
        let (a, b) = (D0 + 3 * HOUR, D0 + 4 * HOUR);
        assert_eq!(actions(&i), [until(a), until(b)]);
        i.now = a - 1;
        assert_eq!(actions(&i), [until(a), until(b)]);
        i.now = a;
        assert_eq!(actions(&i), [Action::Start, until(b)]);

        // A train behind a waiting one starts only if it is over before the waiter's slot.
        let last = Candidate {
            go_last: true,
            ..train("c", 5)
        };
        let mut i = input(D0 + HOUR, vec![expecting("a", 20, D0 + 2 * HOUR), last]);
        assert_eq!(actions(&i), [until(a), Action::Start]);
        i.now = D0 + 2 * HOUR + 30 * MIN_MS;
        assert_eq!(actions(&i), [until(a), until(a)]);
        // With known room for both it need not.
        i.candidates[0].needs = Some(mac(1));
        i.candidates[1].needs = Some(mac(1));
        i.room.free = mac(2);
        assert_eq!(actions(&i), [until(a), Action::Start]);
    }

    #[test]
    fn an_empty_queue_still_waits_for_a_ticket_about_to_land() {
        let mut i = input(D0, vec![expecting("a", 3, D0 + HOUR)]);
        let latest = END - DEFAULT_BUILD_MS;
        assert_eq!(actions(&i), [until(latest)]);
        // It landed, or the next one comes too late to be worth waiting for.
        for due in [None, Some(latest), Some(latest + 1)] {
            i.candidates[0].ticket_due_ms = due;
            assert_eq!(actions(&i), [Action::Start]);
        }
        i.candidates[0].ticket_due_ms = Some(D0 + HOUR);
        i.candidates[0].request = Request::First(0);
        assert_eq!(actions(&i), [Action::Start]);
        i.candidates[0].request = Request::None;
        i.now = latest;
        assert_eq!(actions(&i), [Action::Start]);
        i.now = latest + 1;
        assert_eq!(actions(&i), [Action::Skip]);
        // A build longer than the night never starts.
        i.now = D0;
        i.candidates[0].usual_ms = Some(7 * HOUR);
        assert_eq!(actions(&i), [Action::Skip]);
    }

    #[test]
    fn a_second_release_needs_known_free_macos_runners() {
        let needing = |name: &str, tickets| Candidate {
            needs: Some(mac(1)),
            ..train(name, tickets)
        };
        let mut i = input(D0, vec![needing("a", 30), needing("b", 20)]);
        assert_eq!(actions(&i), [Action::Start, HELD]);
        i.room.free = mac(1);
        assert_eq!(actions(&i), [Action::Start, HELD]);
        i.room.free = mac(2);
        assert_eq!(actions(&i), [Action::Start, Action::Start]);
        // Never a third.
        i.candidates.push(needing("c", 10));
        i.room.free = mac(9);
        assert_eq!(actions(&i), [Action::Start, Action::Start, HELD]);

        // Beside a running one, whose runners are taken already.
        let mut i = input(D0, vec![needing("b", 20)]);
        i.room.running.push(Running {
            project: "a".into(),
            needs: Some(mac(1)),
            ..Default::default()
        });
        i.room.free = mac(1);
        assert_eq!(actions(&i), [Action::Start]);
        i.room.free = mac(0);
        assert_eq!(actions(&i), [HELD]);
        i.room.free = Runners::from([("linux".to_string(), 4)]);
        assert_eq!(actions(&i), [HELD]);
        i.room.free = mac(4);
        i.room.running[0].needs = None;
        assert_eq!(actions(&i), [HELD]);
        i.room.running[0].needs = Some(mac(1));
        i.candidates[0].needs = None;
        assert_eq!(actions(&i), [HELD]);
    }

    #[test]
    fn the_owners_running_release_holds_automatic_ones() {
        let mut i = input(
            D0,
            vec![Candidate {
                needs: Some(mac(1)),
                ..train("a", 3)
            }],
        );
        i.room.free = mac(8);
        i.room.running.push(Running {
            project: "z".into(),
            owners: true,
            needs: Some(mac(1)),
            ..Default::default()
        });
        assert_eq!(actions(&i), [HELD]);
        assert_eq!(
            plan(&i).entries[0].why,
            "A release of the owner's is running."
        );
        i.candidates[0].request = Request::First(0);
        assert_eq!(actions(&i), [HELD]);
        i.room.running[0].owners = false;
        assert_eq!(actions(&i), [Action::Start]);

        // A busy pipeline holds automatic trains, not the owner's first.
        i.room.running.clear();
        i.candidates[0].busy = Some("batch #12 is being tested".into());
        assert_eq!(actions(&i), [Action::Start]);
        i.candidates[0].request = Request::None;
        assert_eq!(actions(&i), [HELD]);
        assert_eq!(plan(&i).entries[0].why, "waits: batch #12 is being tested");

        // A skip request and a hold are listed and do not start.
        i.candidates[0].busy = None;
        i.candidates[0].request = Request::Skip;
        assert_eq!(actions(&i), [Action::Skip]);
        i.candidates[0].request = Request::First(0);
        i.candidates[0].hold = Some("the signing key is missing".into());
        assert_eq!(actions(&i), [Action::Skip]);
        assert_eq!(
            plan(&i).entries[0].why,
            "It is held: the signing key is missing."
        );
        i.candidates[0].hold = None;
        i.candidates[0].not_before_ms = Some(D0 + HOUR);
        assert_eq!(actions(&i), [until(D0 + HOUR)]);
        i.candidates[0].not_before_ms = Some(END);
        assert_eq!(actions(&i), [Action::Skip]);
    }

    #[test]
    fn the_window_crosses_midnight_and_nothing_starts_outside_it() {
        let w = Window::default();
        let night = w.night(D0 - 1, 0);
        assert_eq!((night.start_ms, night.end_ms), (OPEN, END));
        for now in [OPEN, D0, END - 1] {
            assert_eq!(w.night(now, 0), night);
        }
        // Outside it is the next night to open.
        assert_eq!(w.night(OPEN - 1, 0), night);
        assert_eq!(w.night(END, 0).start_ms, OPEN + DAY_MS);
        assert_eq!(w.night(END, 0).day, night.day + 1);
        // Two hours east of UTC it opens two hours sooner.
        assert_eq!(w.night(D0, 120).start_ms, OPEN - 2 * HOUR);

        let mut i = input(OPEN - 1, vec![train("a", 3)]);
        assert_eq!(actions(&i), [until(OPEN)]);
        i.now = OPEN;
        assert_eq!(actions(&i), [Action::Start]);
        for now in [END, D0 + 12 * HOUR] {
            i.now = now;
            assert_eq!(actions(&i), [until(OPEN + DAY_MS)]);
        }
        // A ready build made since the window opened is tonight's.
        i.now = D0 + HOUR;
        i.candidates[0].ready_age_ms = Some(2 * HOUR);
        assert_eq!(actions(&i), [Action::Done]);
        i.candidates[0].ready_age_ms = Some(2 * HOUR + 1);
        assert_eq!(actions(&i), [Action::Start]);
    }
}
