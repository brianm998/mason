// SPDX-License-Identifier: GPL-3.0-or-later

//! Machine classes (`compile`, `test-suite`, `exclusive`) held by kernel file
//! locks, so a dead holder frees its resource automatically (Part 7).
//!
//! Layout under the locks directory:
//!
//! * `<class>.<i>.lock`: one file per slot of a class. A holder takes the
//!   slots it needs with a non-blocking exclusive `flock`.
//! * `machine.lock`: every holder of a machine class takes it *shared*; an
//!   exclusive (whole machine) holder takes it exclusively, so the two can
//!   never overlap.
//! * `lease-<id>.lock`: a marker each holder locks for as long as it lives.
//!   Whether a lease is still alive is whether that marker is still locked.
//! * `<class>.<i>.holder`: who holds a slot and since when, for display.
//!
//! Every lock taken here is unlocked explicitly, never left to the close: a child another thread
//! is spawning holds a copy of the descriptor until its `exec`, and closing ours alone would
//! leave the lock held that long.
//!
//! Nothing here queues. Order is decided by `mason-scheduler`; this only
//! makes the grant real, and proves after the fact that a holder is gone.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What a holder wants from the machine classes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Take {
    /// Units of each machine class.
    pub classes: BTreeMap<String, u32>,
    /// The whole machine.
    pub exclusive: bool,
}

/// What a slot's sidecar says about its holder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HolderInfo {
    pub label: String,
    pub since_ms: u64,
    /// The process that took the slot, and its lease (0 when an older holder
    /// did not record them).
    pub pid: u32,
    pub lease: u64,
}

#[derive(Debug)]
pub enum TakeError {
    /// Something is held by another process right now.
    Busy,
    Io(io::Error),
}

impl From<io::Error> for TakeError {
    fn from(e: io::Error) -> Self {
        TakeError::Io(e)
    }
}

impl std::fmt::Display for TakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TakeError::Busy => write!(f, "a slot is held by another process"),
            TakeError::Io(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Locks {
    dir: PathBuf,
    /// Open marker files for [`Locks::alive`], so asking again after a pass is one `flock` and
    /// not an open and a close. They hold no lock (see `alive`); only a descriptor.
    probes: std::sync::Arc<std::sync::Mutex<BTreeMap<u64, (File, Instant)>>>,
}

/// How long a marker's descriptor is kept after the last time it was asked about, and how many
/// are kept at most, so a lease that has ended leaves nothing open for long.
const PROBE_KEPT: Duration = Duration::from_secs(10);
const PROBES_MAX: usize = 512;

/// Everything one holder has locked. Dropping it (or the process dying)
/// releases every lock.
#[derive(Debug)]
pub struct Held {
    // Held only to keep the kernel locks; released on drop.
    _locks: Vec<Flock>,
    paths: Vec<PathBuf>,
    marker: PathBuf,
}

impl Held {
    /// The slot files this holder has, for display.
    pub fn slots(&self) -> &[PathBuf] {
        &self.paths
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for p in &self.paths {
            let _ = std::fs::remove_file(p.with_extension("holder"));
        }
        let _ = std::fs::remove_file(&self.marker);
    }
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

/// A file this process has locked, unlocked when dropped (see the module documentation).
#[derive(Debug)]
struct Flock(File);

impl Drop for Flock {
    fn drop(&mut self) {
        // Nothing to do on failure: the close that follows releases the lock too.
        let _ = self.0.unlock();
    }
}

/// Take a non-blocking `flock` (`LockFileEx` on Windows) on `path`; `None` if
/// someone else holds a conflicting one. The lock lasts as long as the [`Flock`].
fn lock(path: &Path, exclusive: bool) -> Result<Option<Flock>, io::Error> {
    let f = open(path)?;
    let got = if exclusive {
        f.try_lock()
    } else {
        f.try_lock_shared()
    };
    match got {
        Ok(()) => Ok(Some(Flock(f))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

impl Locks {
    pub fn new(dir: impl Into<PathBuf>) -> io::Result<Locks> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Locks {
            dir,
            probes: Default::default(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn slot(&self, class: &str, i: u32) -> PathBuf {
        self.dir.join(format!("{class}.{i}.lock"))
    }

    fn marker(&self, lease: u64) -> PathBuf {
        self.dir.join(format!("lease-{lease}.lock"))
    }

    /// Take everything or nothing. `capacity` is each class's current limit
    /// (how many slot files exist for it).
    pub fn take(
        &self,
        lease: u64,
        label: &str,
        since_ms: u64,
        want: &Take,
        capacity: &BTreeMap<String, u32>,
    ) -> Result<Held, TakeError> {
        let uses_machine = want.exclusive || !want.classes.is_empty();
        self.take_slots(lease, label, since_ms, want, capacity, uses_machine)
    }

    /// [`Locks::take`] for a holder that the scheduler lets run beside a whole-machine holder:
    /// it takes its slots and marker, and leaves `machine.lock` to the exclusive holder. When
    /// that holder has every slot of a class, this one takes a spare slot above the limit
    /// (#5045). Only for a grant the scheduler made so; every other take keeps the two apart.
    pub fn take_beside(
        &self,
        lease: u64,
        label: &str,
        since_ms: u64,
        want: &Take,
        capacity: &BTreeMap<String, u32>,
    ) -> Result<Held, TakeError> {
        self.take_slots(lease, label, since_ms, want, capacity, false)
    }

    fn take_slots(
        &self,
        lease: u64,
        label: &str,
        since_ms: u64,
        want: &Take,
        capacity: &BTreeMap<String, u32>,
        machine_lock: bool,
    ) -> Result<Held, TakeError> {
        let mut locks: Vec<Flock> = vec![];
        let mut paths: Vec<PathBuf> = vec![];
        let machine = self.dir.join("machine.lock");
        if machine_lock {
            match lock(&machine, want.exclusive)? {
                Some(l) => locks.push(l),
                None => return Err(TakeError::Busy),
            }
        }
        for (class, n) in &want.classes {
            let cap = capacity.get(class).copied().unwrap_or(0);
            let mut got = 0;
            // Beside the whole-machine holder there are `n` spare slots above the limit.
            let last = if machine_lock {
                cap
            } else {
                cap.saturating_add(*n)
            };
            for i in 0..last {
                if got == *n {
                    break;
                }
                let p = self.slot(class, i);
                if let Some(l) = lock(&p, true)? {
                    locks.push(l);
                    paths.push(p);
                    got += 1;
                }
            }
            if got < *n {
                // Dropping `locks` releases the partial set: all or nothing.
                return Err(TakeError::Busy);
            }
        }
        let marker = self.marker(lease);
        match lock(&marker, true)? {
            Some(l) => locks.push(l),
            None => return Err(TakeError::Busy),
        }
        for p in &paths {
            let _ = std::fs::write(
                p.with_extension("holder"),
                format!("{label}\t{since_ms}\t{}\t{lease}\n", std::process::id()),
            );
        }
        Ok(Held {
            _locks: locks,
            paths,
            marker,
        })
    }

    /// Remove the `lease-<id>.lock` markers of other boots (an id's high 32 bits are its
    /// epoch) that nobody holds. A held one belongs to a live old client and stays.
    /// Returns how many were removed.
    pub fn sweep_other_epochs(&self, epoch: u64) -> usize {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return 0;
        };
        let mut n = 0;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(id) = name
                .strip_prefix("lease-")
                .and_then(|r| r.strip_suffix(".lock"))
                .and_then(|r| r.parse::<u64>().ok())
            else {
                continue;
            };
            if id >> 32 == epoch {
                continue;
            }
            if let Ok(Some(_ours)) = lock(&e.path(), true) {
                if std::fs::remove_file(e.path()).is_ok() {
                    n += 1;
                }
            }
        }
        n
    }

    /// Is the holder of this lease still running? True while its marker is
    /// locked. A lease that never locked its marker reads as not alive, so a
    /// caller gives a new grant a moment to take its locks before asking.
    pub fn alive(&self, lease: u64) -> bool {
        let m = self.marker(lease);
        if !m.exists() {
            self.probes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&lease);
            return false;
        }
        // The kernel is asked every time: a kept descriptor saves the open, never the answer.
        // `flock` locks belong to an open file description, so this one conflicts with the
        // holder's exactly as a fresh open would.
        let kept = {
            let mut g = self.probes.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            g.retain(|_, (_, at)| now.duration_since(*at) < PROBE_KEPT);
            g.remove(&lease).map(|(f, _)| f)
        };
        let mut kept = kept;
        loop {
            let reused = kept.is_some();
            let f = match kept.take() {
                Some(f) => f,
                None => match open(&m) {
                    Ok(f) => f,
                    Err(_) => return true,
                },
            };
            match f.try_lock() {
                // A kept descriptor may be on a file that has been replaced since, so "free" from
                // one is not believed: it is asked again on a fresh open of the path.
                Ok(()) if reused => drop(Flock(f)),
                Ok(()) => {
                    // We got it, so nobody holds it: the holder is gone. Dropping this frees it.
                    let _free = Flock(f);
                    let _ = std::fs::remove_file(&m);
                    return false;
                }
                Err(_) => {
                    let mut g = self.probes.lock().unwrap_or_else(|e| e.into_inner());
                    if g.len() < PROBES_MAX {
                        g.insert(lease, (f, Instant::now()));
                    }
                    return true;
                }
            }
        }
    }

    /// Who holds each slot of a class right now (`None` is free). Reads the
    /// kernel, not the sidecar, to decide whether a slot is held.
    pub fn slots(&self, class: &str, capacity: u32) -> Vec<Option<HolderInfo>> {
        (0..capacity)
            .map(|i| {
                let p = self.slot(class, i);
                if !p.exists() {
                    return None;
                }
                match lock(&p, true) {
                    Ok(Some(_free)) => None,
                    _ => Some(
                        std::fs::read_to_string(p.with_extension("holder"))
                            .ok()
                            .and_then(|t| {
                                let mut f = t.trim_end().split('\t');
                                let label = f.next()?.to_string();
                                let since_ms = f.next()?.parse().ok()?;
                                let pid = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                                let lease = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                                Some(HolderInfo {
                                    label,
                                    since_ms,
                                    pid,
                                    lease,
                                })
                            })
                            .unwrap_or(HolderInfo {
                                label: "unknown".into(),
                                since_ms: 0,
                                pid: 0,
                                lease: 0,
                            }),
                    ),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(items: &[(&str, u32)]) -> BTreeMap<String, u32> {
        items.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn want(items: &[(&str, u32)], exclusive: bool) -> Take {
        Take {
            classes: caps(items),
            exclusive,
        }
    }

    #[test]
    fn a_marker_of_another_epoch_does_not_block_and_is_swept_when_free() {
        let d = tempfile::tempdir().unwrap();
        let old = Locks::new(d.path()).unwrap();
        let new = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 2)]);
        let id1 = (1u64 << 32) | 7;
        let id2 = (2u64 << 32) | 7;
        let held = old
            .take(id1, "old", 1, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        // The same counter value in a newer boot locks its own marker.
        let mine = new
            .take(id2, "new", 2, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        assert!(new.alive(id1) && new.alive(id2));
        // A held old marker survives the sweep; a free one left behind goes.
        assert_eq!(new.sweep_other_epochs(2), 0);
        drop(held);
        let stale = d.path().join(format!("lease-{}.lock", (1u64 << 32) | 9));
        std::fs::write(&stale, "").unwrap();
        assert_eq!(new.sweep_other_epochs(2), 1);
        assert!(!stale.exists());
        assert!(new.alive(id2), "the current epoch's marker is untouched");
        drop(mine);
    }

    #[test]
    fn slots_are_taken_all_or_nothing_and_released_on_drop() {
        let d = tempfile::tempdir().unwrap();
        let l = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 2)]);
        let a = l
            .take(1, "#1", 5, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        let b = l
            .take(2, "#2", 6, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        assert!(matches!(
            l.take(3, "#3", 7, &want(&[("compile", 1)], false), &cap),
            Err(TakeError::Busy)
        ));
        let held = l.slots("compile", 2);
        assert!(held.iter().all(|s| s.is_some()));
        assert_eq!(held[0].as_ref().unwrap().label, "#1");
        drop(a);
        // Two wanted, one free: nothing is kept.
        assert!(matches!(
            l.take(4, "#4", 8, &want(&[("compile", 2)], false), &cap),
            Err(TakeError::Busy)
        ));
        assert!(
            l.slots("compile", 2)[0].is_none(),
            "the partial take was undone"
        );
        drop(b);
        assert!(l
            .take(5, "#5", 9, &want(&[("compile", 2)], false), &cap)
            .is_ok());
    }

    #[test]
    fn a_dropped_holder_frees_its_slot_while_a_copy_of_its_descriptor_is_open() {
        let d = tempfile::tempdir().unwrap();
        let l = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 1)]);
        let one = want(&[("compile", 1)], false);
        let held = l.take(1, "#1", 0, &one, &cap).unwrap();
        // What a child being spawned by another thread holds until its `exec`.
        let copies: Vec<File> = held
            ._locks
            .iter()
            .map(|f| f.0.try_clone().unwrap())
            .collect();
        drop(held);
        assert!(l.slots("compile", 1)[0].is_none(), "the slot is free");
        assert!(l.take(2, "#2", 0, &one, &cap).is_ok());
        drop(copies);
    }

    #[test]
    fn exclusive_and_machine_class_holders_never_overlap() {
        let d = tempfile::tempdir().unwrap();
        let l = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 4)]);
        let c = l
            .take(1, "#1", 0, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        assert!(matches!(
            l.take(2, "#2", 0, &want(&[], true), &cap),
            Err(TakeError::Busy)
        ));
        drop(c);
        let e = l.take(2, "#2", 0, &want(&[], true), &cap).unwrap();
        assert!(matches!(
            l.take(3, "#3", 0, &want(&[("compile", 1)], false), &cap),
            Err(TakeError::Busy)
        ));
        drop(e);
        assert!(l
            .take(3, "#3", 0, &want(&[("compile", 1)], false), &cap)
            .is_ok());
    }

    #[test]
    fn share_machine_keeps_exclusive_takes_out() {
        let d = tempfile::tempdir().unwrap();
        let l = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 2)]);
        let e = l.take(1, "#1", 0, &want(&[], true), &cap).unwrap();
        let one = want(&[("compile", 1)], false);
        let beside = l.take_beside(2, "#2", 0, &one, &cap).unwrap();
        assert!(matches!(
            l.take(3, "#3", 0, &one, &cap),
            Err(TakeError::Busy)
        ));
        assert!(l.slots("compile", 2)[0].is_some() && l.alive(2));
        drop(e);
        drop(beside);
        // A holder of the machine and every compile slot still leaves room beside it.
        let all = l
            .take(3, "#3", 0, &want(&[("compile", 2)], true), &cap)
            .unwrap();
        assert!(l.take_beside(4, "#4", 0, &one, &cap).is_ok());
        drop(all);
        assert!(l.take(3, "#3", 0, &want(&[], true), &cap).is_ok());
    }

    #[test]
    fn a_lease_is_alive_while_its_marker_is_locked() {
        let d = tempfile::tempdir().unwrap();
        let l = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 1)]);
        assert!(!l.alive(1), "never taken");
        let h = l
            .take(1, "#1", 0, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        assert!(l.alive(1));
        drop(h);
        assert!(!l.alive(1));
    }

    #[test]
    fn a_kept_descriptor_never_makes_a_dead_lease_alive_or_a_live_one_dead() {
        let d = tempfile::tempdir().unwrap();
        let l = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 1)]);
        let h = l
            .take(1, "#1", 0, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        // Asked again and again, each answer is the kernel's.
        for _ in 0..3 {
            assert!(l.alive(1));
        }
        assert_eq!(l.probes.lock().unwrap().len(), 1, "one descriptor kept");
        drop(h);
        assert!(
            !l.alive(1),
            "the holder is gone: dead at once, not after a while"
        );
        assert!(
            l.probes.lock().unwrap().is_empty(),
            "nothing kept for a dead lease"
        );
        // The same lease taken again: its new marker is not mistaken for the old, dead one.
        let h = l
            .take(1, "#1", 0, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        assert!(l.alive(1));
        assert!(l.alive(1));
        drop(h);
        assert!(!l.alive(1));
    }

    #[test]
    fn a_descriptor_kept_on_a_replaced_marker_is_not_believed() {
        let d = tempfile::tempdir().unwrap();
        let l = Locks::new(d.path()).unwrap();
        let cap = caps(&[("compile", 1)]);
        let h = l
            .take(7, "#7", 0, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        assert!(l.alive(7));
        // The marker is removed behind our back, and the lease takes a new one.
        drop(h);
        let h = l
            .take(7, "#7", 0, &want(&[("compile", 1)], false), &cap)
            .unwrap();
        assert!(l.alive(7), "the live holder of the new marker is alive");
        assert!(l.marker(7).exists(), "and its marker was not reaped");
        drop(h);
    }
}
