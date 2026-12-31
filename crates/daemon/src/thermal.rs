// SPDX-License-Identifier: GPL-3.0-or-later

//! How far macOS holds the CPU below full speed for heat or power, for the thermal gate.
//!
//! On the owner's iMac Pro the SMC's power-limit storms (`fSMC_PLimitNotification`, thousands in
//! the kernel log) came minutes before T2 watchdog resets on 2026-11-18 at 07:29 and 12:23, with
//! a third of the machine busy, and ten minutes after the second the speed limit sat at 27% under
//! two test suites and two compiles. Starting more work then only piles it up.
//!
//! The reading is `CPU_Speed_Limit` from `/usr/bin/pmset -g therm` (100: not limited), taken on a
//! thread of its own every few seconds, so a slow `pmset` never blocks the broker. A low reading
//! keeps counting for [`HOLD_MS`], so work does not pile back in the moment the limit lifts.
//!
//! `pmset` is not enough on that machine (task 693): through 31 h of 2026-11-18/19 its speed
//! limit stayed at 100 while the SMC power-limited the package and the die ran at 90 °C or more
//! for 647 minutes, up to 99.6 °C. So the sampler also reads the die temperature and the SMC's
//! power-limit state from the `AppleSMC` IOKit service (no root needed). Both are `None` when the
//! service or a key is missing, and then the gate behaves as it did with `pmset` alone.
//!
//! The SMC keys read for the power limit were never confirmed to track it. What did come before
//! every T2 reset is in the kernel log: `X86PlatformPlugin fSMC_PLimitNotification`, 90 to 250
//! times a minute (2026-12-01: from 07:16 before the 07:18 hang, from 07:24 before the 07:40
//! one), and none in quiet hours. So the sampler also follows those notices with `log stream`
//! and counts the package as power-limited while they come [`PLIMIT_PER_MIN`] times a minute.
//! Only on an Intel Mac: Apple silicon has no `X86PlatformPlugin`, so the notice never comes
//! ([`has_power_notices`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// A low reading keeps counting for this long after the limit lifts.
pub const HOLD_MS: u64 = 60_000;

/// Power limiting must have lasted this long before it holds work.
pub const LIMIT_MS: u64 = 30_000;

/// No reading yet, or the reading failed.
const NONE: u32 = u32::MAX;

/// The kernel's notice each time the SMC moves the package power limit.
pub const PLIMIT_NOTICE: &str = "fSMC_PLimitNotification";

/// Whether a machine of this architecture (`std::env::consts::ARCH`) can write [`PLIMIT_NOTICE`]:
/// it comes from the Intel power driver. Elsewhere `log stream` finds nothing and costs a lot,
/// since it makes macOS stream every message of every process: on 2026-12-25 the streams of the
/// daemons that tests had started took five of an Apple silicon Mac's 36 cores. Pure.
pub fn has_power_notices(arch: &str) -> bool {
    matches!(arch, "x86_64" | "x86")
}

/// This many notices within a minute count as power limiting. Storms before the resets ran at
/// 90-250 a minute; a few a minute come at boot and during short bursts of load.
pub const PLIMIT_PER_MIN: u32 = 30;

/// When the power-limit notices came, over the last minute. Pure: the caller gives the clock.
#[derive(Debug, Default)]
pub struct NoticeRate {
    times: VecDeque<u64>,
}

impl NoticeRate {
    const WINDOW_MS: u64 = 60_000;

    fn prune(&mut self, now: u64) {
        while self
            .times
            .front()
            .is_some_and(|t| now.saturating_sub(*t) >= Self::WINDOW_MS)
        {
            self.times.pop_front();
        }
    }

    pub fn add(&mut self, now: u64) {
        self.times.push_back(now);
        self.prune(now);
    }

    /// Notices within the last minute.
    pub fn per_min(&mut self, now: u64) -> u32 {
        self.prune(now);
        self.times.len() as u32
    }
}

/// Whether the package counts as power-limited: the SMC says so, or the notices come at
/// [`PLIMIT_PER_MIN`] or more. `None` when neither can be read.
pub fn limited_now(smc: Option<bool>, notices_per_min: Option<u32>) -> Option<bool> {
    match (smc, notices_per_min) {
        (None, None) => None,
        (s, n) => Some(s.unwrap_or(false) || n.is_some_and(|n| n >= PLIMIT_PER_MIN)),
    }
}

/// Where the numbers come from. Tests inject their own.
pub trait ThermalSource: Send + Sync + std::fmt::Debug {
    /// The CPU speed limit in percent (100: full speed), or `None` if nothing is known.
    fn speed_pct(&self) -> Option<u32>;
    /// The hottest CPU die reading in °C over the hold time, `None` if the SMC cannot be read.
    fn die_c(&self) -> Option<f32> {
        None
    }
    /// How long the SMC has been power-limiting the package, in ms (0: not limited), `None` if
    /// that cannot be read. It keeps its value for the hold time after the limit lifts.
    fn limited_ms(&self) -> Option<u64> {
        None
    }
}

/// A fixed, settable value.
#[derive(Debug)]
pub struct FakeThermal {
    speed: AtomicU32,
    /// Die temperature in tenths of a degree.
    die_dc: AtomicU32,
    limited_ms: AtomicU32,
}

impl FakeThermal {
    pub fn new(pct: u32) -> Arc<FakeThermal> {
        Arc::new(FakeThermal {
            speed: AtomicU32::new(pct),
            die_dc: AtomicU32::new(NONE),
            limited_ms: AtomicU32::new(NONE),
        })
    }
    pub fn set(&self, pct: u32) {
        self.speed.store(pct, Ordering::SeqCst);
    }
    /// Inject a die temperature in °C.
    pub fn set_die(&self, c: f32) {
        self.die_dc
            .store((c * 10.0).round() as u32, Ordering::SeqCst);
    }
    /// Inject how long power limiting has been on, in ms.
    pub fn set_limited_ms(&self, ms: u32) {
        self.limited_ms.store(ms, Ordering::SeqCst);
    }
}

impl ThermalSource for FakeThermal {
    fn speed_pct(&self) -> Option<u32> {
        Some(self.speed.load(Ordering::SeqCst))
    }
    fn die_c(&self) -> Option<f32> {
        match self.die_dc.load(Ordering::SeqCst) {
            NONE => None,
            d => Some(d as f32 / 10.0),
        }
    }
    fn limited_ms(&self) -> Option<u64> {
        match self.limited_ms.load(Ordering::SeqCst) {
            NONE => None,
            m => Some(u64::from(m)),
        }
    }
}

/// `CPU_Speed_Limit` from `pmset -g therm`'s output, `None` if it is not there.
pub fn parse_speed_limit(text: &str) -> Option<u32> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "CPU_Speed_Limit").then(|| v.trim().parse().ok())?
    })
}

/// The macOS thermal pressure level from `notifyutil -g com.apple.system.thermalpressurelevel`
/// (0 nominal, 1 light, 2 moderate, 3 heavy, 4 sleeping). Apple Silicon Macs have no SMC die
/// key of the Intel layout this module reads, so a node there is judged by this level too.
pub fn parse_pressure_level(text: &str) -> Option<u32> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(' ')?;
        (k.trim() == "com.apple.system.thermalpressurelevel").then(|| v.trim().parse().ok())?
    })
}

/// A pressure level at which a node takes no new work: "heavy" or worse.
pub const PRESSURE_HOT: u32 = 3;

/// The current thermal pressure level, `None` off macOS or if `notifyutil` says nothing.
pub fn pressure_level() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let o = std::process::Command::new("/usr/bin/notifyutil")
            .args(["-g", "com.apple.system.thermalpressurelevel"])
            .output()
            .ok()?;
        parse_pressure_level(&String::from_utf8_lossy(&o.stdout))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The lowest reading within the last `hold_ms`, from `(ms, pct)` samples, oldest first.
pub fn held_low(samples: &VecDeque<(u64, u32)>, now_ms: u64, hold_ms: u64) -> Option<u32> {
    samples
        .iter()
        .filter(|(t, _)| now_ms.saturating_sub(*t) <= hold_ms)
        .map(|(_, p)| *p)
        .min()
}

/// Why the machine counts as hot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hot {
    /// `pmset`'s speed limit, in percent, is under the minimum.
    Speed(u32),
    /// The die, in whole °C, is at or over the maximum.
    Die(u32),
    /// The SMC has power-limited the package for this many ms.
    Limited(u64),
}

impl Hot {
    /// The words for a wait: "die 97 °C", "power limited".
    pub fn why(&self) -> String {
        match self {
            Hot::Speed(p) => format!("CPU held to {p}% of its speed"),
            Hot::Die(c) => format!("die {c} °C"),
            Hot::Limited(_) => "power limited".into(),
        }
    }
}

/// Below this share of the machine busy, a power or speed limit does not hold work. The
/// iMac Pro's SMC can keep the package power-limited for hours with the CPU nearly idle
/// (2026-12-05: 77 minutes at 4-16% busy, die 77 °C), and the machine runs safely like that;
/// the T2 resets came with a third of it busy or more. So a limit counts only while the work is
/// the heat: a busy machine, or work the shed has already stopped for it ([`loaded`]).
pub const HEAT_BUSY_PCT: u32 = 25;

/// Whether the machine is loaded enough for a power or speed limit to count: busy at or over
/// [`HEAT_BUSY_PCT`], or holding work stopped for heat (so stopping it does not lift the hold
/// and start it again). No CPU reading counts as loaded, as before there was one.
pub fn loaded(busy_pct: Option<u32>, shed_holding: bool) -> bool {
    shed_holding || busy_pct.is_none_or(|b| b >= HEAT_BUSY_PCT)
}

/// The combined decision. Hot when the die is at or over `max_c` (0: ignore the die and the
/// power limit), or, while the machine is `loaded`, when the speed limit is under `min_pct` (0:
/// ignore it) or power limiting has lasted [`LIMIT_MS`]. A missing reading never makes it hot,
/// so with only `pmset` this is the old gate.
pub fn hot(
    speed_pct: Option<u32>,
    die_c: Option<f32>,
    limited_ms: Option<u64>,
    loaded: bool,
    min_pct: u32,
    max_c: u32,
) -> Option<Hot> {
    if let Some(p) = speed_pct.filter(|p| loaded && min_pct > 0 && *p < min_pct) {
        return Some(Hot::Speed(p));
    }
    if max_c == 0 {
        return None;
    }
    if let Some(c) = die_c.filter(|c| *c >= max_c as f32) {
        return Some(Hot::Die(c.round() as u32));
    }
    limited_ms
        .filter(|m| loaded && *m >= LIMIT_MS)
        .map(Hot::Limited)
}

/// What the sampler knows now, with the hold applied.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub speed_pct: Option<u32>,
    pub die_c: Option<f32>,
    pub limited_ms: Option<u64>,
    /// Power-limit notices in the kernel log over the last minute (`None`: not followed).
    pub notices_per_min: Option<u32>,
    /// When the sampler took it (ms since the epoch); 0 for none. A reading older than
    /// [`STALE_MS`] is missing, and a missing reading is never hot (#2926).
    pub at_ms: u64,
}

/// How old a [`Reading`] may be before it counts as missing.
pub const STALE_MS: u64 = 60_000;

impl Reading {
    /// This reading as of `now`: itself while fresh, the empty one when it is stale.
    pub fn fresh(self, now: u64) -> Reading {
        if self.at_ms == 0 || now.saturating_sub(self.at_ms) > STALE_MS {
            Reading::default()
        } else {
            self
        }
    }
}

/// The samples behind a [`Reading`]. Pure: the sampler thread feeds it the clock.
#[derive(Debug, Default)]
pub struct Tracker {
    speed: VecDeque<(u64, u32)>,
    die: VecDeque<(u64, f32)>,
    limited_since: Option<u64>,
    limited_last: Option<u64>,
    limit_known: bool,
}

impl Tracker {
    /// Add one round of readings; `None` means that reading failed.
    pub fn update(
        &mut self,
        now: u64,
        speed: Option<u32>,
        die: Option<f32>,
        limited: Option<bool>,
    ) {
        if let Some(p) = speed {
            self.speed.push_back((now, p));
        }
        if let Some(c) = die {
            self.die.push_back((now, c));
        }
        while self
            .speed
            .front()
            .is_some_and(|(t, _)| now.saturating_sub(*t) > HOLD_MS)
        {
            self.speed.pop_front();
        }
        while self
            .die
            .front()
            .is_some_and(|(t, _)| now.saturating_sub(*t) > HOLD_MS)
        {
            self.die.pop_front();
        }
        if let Some(l) = limited {
            self.limit_known = true;
            if l {
                self.limited_since.get_or_insert(now);
                self.limited_last = Some(now);
            }
        }
        // An episode ends once the limit has been off for the hold time.
        if self
            .limited_last
            .is_some_and(|t| now.saturating_sub(t) > HOLD_MS)
        {
            self.limited_since = None;
            self.limited_last = None;
        }
    }

    pub fn reading(&self, now: u64) -> Reading {
        Reading {
            speed_pct: held_low(&self.speed, now, HOLD_MS),
            die_c: self
                .die
                .iter()
                .filter(|(t, _)| now.saturating_sub(*t) <= HOLD_MS)
                .map(|(_, c)| *c)
                .fold(None, |m: Option<f32>, c| Some(m.map_or(c, |m| m.max(c)))),
            limited_ms: self
                .limit_known
                .then(|| match (self.limited_since, self.limited_last) {
                    (Some(s), Some(l)) => l.saturating_sub(s),
                    _ => 0,
                }),
            notices_per_min: None,
            at_ms: now,
        }
    }
}

/// `sp78`: signed 8.8 fixed point, big-endian (the SMC's temperatures).
pub fn decode_sp78(b: [u8; 2]) -> f32 {
    f32::from(i16::from_be_bytes(b)) / 256.0
}

/// `fpe2`: unsigned 14.2 fixed point, big-endian.
pub fn decode_fpe2(b: [u8; 2]) -> f32 {
    f32::from(u16::from_be_bytes(b)) / 4.0
}

/// `flt`: a 32-bit float in the machine's byte order (little-endian on the Intel Macs).
pub fn decode_flt(b: [u8; 4]) -> f32 {
    f32::from_le_bytes(b)
}

/// An SMC value of the given four-character type as a number, `None` for a type or length
/// not handled.
pub fn decode_smc(ty: &[u8; 4], bytes: &[u8]) -> Option<f32> {
    match (ty, bytes) {
        (b"sp78", [a, b, ..]) => Some(decode_sp78([*a, *b])),
        (b"fpe2", [a, b, ..]) => Some(decode_fpe2([*a, *b])),
        (b"flt ", [a, b, c, d, ..]) => Some(decode_flt([*a, *b, *c, *d])),
        _ => None,
    }
}

/// The package is power-limited when its actual power zone limit has been pulled below the
/// nominal one. Both from `PZ1E`/`PZ1F`; see `smc::read_power_limited` for what is unverified.
pub fn is_power_limited(limit: f32, nominal: f32) -> bool {
    nominal > 0.0 && limit < nominal * 0.99
}

/// The 80-byte `SMCKeyData_t` that `AppleSMC` method 2 takes and returns, built by offset so
/// that no struct layout is assumed: key at 0, key info (size at 28, type at 32) , `data8`
/// (the command) at 42, value bytes at 48.
pub mod wire {
    pub const SIZE: usize = 80;
    pub const READ_KEY_INFO: u8 = 9;
    pub const READ_BYTES: u8 = 5;

    pub fn key_u32(key: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*key)
    }

    /// The request for `cmd` on `key`; `size` is the value's size, needed to read its bytes.
    pub fn request(key: &[u8; 4], cmd: u8, size: u32) -> [u8; SIZE] {
        let mut b = [0u8; SIZE];
        b[0..4].copy_from_slice(&key_u32(key).to_ne_bytes());
        b[28..32].copy_from_slice(&size.to_ne_bytes());
        b[42] = cmd;
        b
    }

    /// `(size, type)` from a key-info reply, `None` if the SMC reported an error or no value.
    pub fn key_info(reply: &[u8; SIZE]) -> Option<(u32, [u8; 4])> {
        let size = u32::from_ne_bytes(reply[28..32].try_into().ok()?);
        let ty = u32::from_ne_bytes(reply[32..36].try_into().ok()?).to_be_bytes();
        (reply[40] == 0 && size > 0 && size <= 32).then_some((size, ty))
    }

    /// The value bytes of a read reply, `None` on an SMC error.
    pub fn value(reply: &[u8; SIZE], size: u32) -> Option<&[u8]> {
        (reply[40] == 0 && size <= 32).then(|| &reply[48..48 + size as usize])
    }
}

#[cfg(target_os = "macos")]
mod smc {
    use super::{decode_smc, is_power_limited, wire};
    use std::ffi::{c_char, c_void};

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
        fn IOServiceOpen(service: u32, owning_task: u32, ty: u32, conn: *mut u32) -> i32;
        fn IOServiceClose(conn: u32) -> i32;
        fn IOObjectRelease(obj: u32) -> i32;
        fn IOConnectCallStructMethod(
            conn: u32,
            selector: u32,
            input: *const c_void,
            input_size: usize,
            output: *mut c_void,
            output_size: *mut usize,
        ) -> i32;
    }

    /// An open connection to the `AppleSMC` service.
    pub struct Smc(u32);

    impl Smc {
        #[allow(unsafe_code, deprecated)]
        pub fn open() -> Option<Smc> {
            // SAFETY: the name is a NUL-terminated string; IOServiceMatching returns a dictionary
            // that IOServiceGetMatchingService consumes; `conn` is a live u32 that
            // IOServiceOpen fills in. The service object is released once opened.
            unsafe {
                let m = IOServiceMatching(c"AppleSMC".as_ptr());
                if m.is_null() {
                    return None;
                }
                let svc = IOServiceGetMatchingService(0, m);
                if svc == 0 {
                    return None;
                }
                let mut conn = 0u32;
                let kr = IOServiceOpen(svc, nix::libc::mach_task_self(), 0, &mut conn);
                IOObjectRelease(svc);
                (kr == 0 && conn != 0).then_some(Smc(conn))
            }
        }

        #[allow(unsafe_code)]
        fn call(&self, req: &[u8; wire::SIZE]) -> Option<[u8; wire::SIZE]> {
            let mut out = [0u8; wire::SIZE];
            let mut n = wire::SIZE;
            // SAFETY: both buffers are live, wire::SIZE bytes (the SMCKeyData_t size) and `n`
            // says so; selector 2 is the SMC's struct method.
            let kr = unsafe {
                IOConnectCallStructMethod(
                    self.0,
                    2,
                    req.as_ptr().cast(),
                    wire::SIZE,
                    out.as_mut_ptr().cast(),
                    &mut n,
                )
            };
            (kr == 0).then_some(out)
        }

        /// A key as a number, `None` if it is missing or of a type not handled.
        pub fn read(&self, key: &[u8; 4]) -> Option<f32> {
            let info = self.call(&wire::request(key, wire::READ_KEY_INFO, 0))?;
            let (size, ty) = wire::key_info(&info)?;
            let r = self.call(&wire::request(key, wire::READ_BYTES, size))?;
            decode_smc(&ty, wire::value(&r, size)?)
        }

        /// The CPU die in °C: the PECI die key, else the hottest core key.
        pub fn die_c(&self) -> Option<f32> {
            let ok = |c: &f32| (1.0..150.0).contains(c);
            self.read(b"TCXc").filter(ok).or_else(|| {
                (b'0'..=b'9')
                    .filter_map(|d| self.read(&[b'T', b'C', d, b'c']).filter(ok))
                    .fold(None, |m: Option<f32>, c| Some(m.map_or(c, |m| m.max(c))))
            })
        }

        /// Whether the package is power-limited. `PZ1E` and `PZ1F` are the package power zone's
        /// limit and actual values; which of them tracks powermetrics' `CPU Plimit` was not
        /// confirmed against the owner's `sudo powermetrics --samplers smc` output.
        pub fn power_limited(&self) -> Option<bool> {
            let limit = self.read(b"PZ1E")?;
            let nominal = self.read(b"PZ1F")?;
            Some(is_power_limited(limit, nominal))
        }
    }

    impl Drop for Smc {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: `self.0` is the connection IOServiceOpen returned, closed once.
            unsafe {
                IOServiceClose(self.0);
            }
        }
    }
}

/// Runs `"$@"` until its own standard input closes, then stops it. The daemon holds the write
/// end of that pipe (opened close-on-exec), so the command ends when the daemon exits or execs a
/// takeover: a bare `log stream` outlived the update self-test's daemon (2026-12-01) and would
/// only have died at the next line it wrote.
pub const TIED_TO_PARENT: &str = "exec 3<&0\n\"$@\" </dev/null & p=$!\n\
     (cat <&3 >/dev/null; kill $p 2>/dev/null) &\nwait $p\n";

/// `cmd` under [`TIED_TO_PARENT`], with a piped standard input the caller keeps open.
pub fn tied_to_parent(cmd: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new("/bin/sh");
    c.args(["-c", TIED_TO_PARENT, "sh"])
        .args(cmd)
        .stdin(std::process::Stdio::piped());
    c
}

/// The followed command's standard input, shared with whoever may end it.
#[cfg(any(target_os = "macos", all(test, unix)))]
#[derive(Default)]
struct Tie {
    stopped: bool,
    stdin: Option<std::process::ChildStdin>,
}

/// Dropping this ends the command being followed and the thread that follows it.
#[cfg(any(target_os = "macos", all(test, unix)))]
struct Following {
    tie: Arc<Mutex<Tie>>,
    /// Never sent on: dropping it cuts the pause before a restart short.
    _stop: std::sync::mpsc::Sender<()>,
}

#[cfg(any(target_os = "macos", all(test, unix)))]
impl Drop for Following {
    fn drop(&mut self) {
        let mut tie = self.tie.lock().unwrap_or_else(|e| e.into_inner());
        tie.stopped = true;
        // [`TIED_TO_PARENT`] stops the command; killing the shell alone would leave it.
        tie.stdin = None;
    }
}

/// Follow `cmd`'s lines that carry [`PLIMIT_NOTICE`], into `rate`; `on` is set while it runs. A
/// command that ends is started again a minute later.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn follow(
    cmd: Vec<String>,
    rate: Arc<Mutex<NoticeRate>>,
    on: Arc<std::sync::atomic::AtomicBool>,
) -> (Following, std::io::Result<std::thread::JoinHandle<()>>) {
    use std::io::BufRead;
    let tie = Arc::new(Mutex::new(Tie::default()));
    let (stop, pause) = std::sync::mpsc::channel();
    let shared = tie.clone();
    let thread = std::thread::Builder::new()
        .name("thermal-notices".into())
        .spawn(move || loop {
            let cmd: Vec<&str> = cmd.iter().map(String::as_str).collect();
            let child = {
                let mut tie = shared.lock().unwrap_or_else(|e| e.into_inner());
                if tie.stopped {
                    return;
                }
                tied_to_parent(&cmd)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map(|mut child| {
                        tie.stdin = child.stdin.take();
                        child
                    })
            };
            if let Ok(mut child) = child {
                on.store(true, Ordering::SeqCst);
                if let Some(out) = child.stdout.take() {
                    for line in std::io::BufReader::new(out).lines() {
                        let Ok(line) = line else { break };
                        if line.contains(PLIMIT_NOTICE) {
                            if let Ok(mut r) = rate.lock() {
                                r.add(crate::daemon::now_ms());
                            }
                        }
                    }
                }
                shared.lock().unwrap_or_else(|e| e.into_inner()).stdin = None;
                let _ = child.kill();
                let _ = child.wait();
                on.store(false, Ordering::SeqCst);
            }
            if !crate::policyd::nap(&pause, std::time::Duration::from_secs(60)) {
                return;
            }
        });
    (Following { tie, _stop: stop }, thread)
}

/// Follow the kernel's power-limit notices with `log stream`.
#[cfg(target_os = "macos")]
fn follow_notices(
    rate: Arc<Mutex<NoticeRate>>,
    on: Arc<std::sync::atomic::AtomicBool>,
) -> Following {
    let predicate = format!("eventMessage CONTAINS \"{PLIMIT_NOTICE}\"");
    let cmd = [
        "/usr/bin/log",
        "stream",
        "--style",
        "compact",
        "--predicate",
        &predicate,
    ];
    follow(cmd.map(String::from).to_vec(), rate, on).0
}

/// `pmset -g therm`, killed after ten seconds: a hung `pmset` must not freeze the sampler.
#[cfg(target_os = "macos")]
fn pmset_therm() -> Option<String> {
    use std::io::Read;
    let mut child = std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "therm"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    // The output is a few lines, far under the pipe's buffer: reading after the wait is safe.
    crate::schedule::wait_limited(child, std::time::Duration::from_secs(10)).ok()?;
    let mut t = String::new();
    out.read_to_string(&mut t).ok()?;
    Some(t)
}

/// The real source: `pmset`, the SMC and the kernel's power-limit notices, on threads of their
/// own, which end once it is dropped.
#[derive(Debug)]
pub struct Sampler {
    reading: Arc<Mutex<Reading>>,
    /// Never sent on: dropping it wakes the sampler thread's nap, which ends it.
    _stop: std::sync::mpsc::Sender<()>,
}

impl Sampler {
    /// Start sampling. Off macOS it never has a reading, so the gate never holds anything.
    /// `track` is given the sampling thread.
    pub fn start(track: impl FnOnce(std::thread::JoinHandle<()>)) -> Arc<Sampler> {
        let v = Arc::new(Mutex::new(Reading::default()));
        let (stop, pause) = std::sync::mpsc::channel::<()>();
        #[cfg(not(target_os = "macos"))]
        let _ = (track, pause);
        #[cfg(target_os = "macos")]
        {
            let out = v.clone();
            let thread = std::thread::Builder::new()
                .name("thermal-sampler".into())
                .spawn(move || {
                    let mut tracker = Tracker::default();
                    let mut smc = smc::Smc::open();
                    let notices = Arc::new(Mutex::new(NoticeRate::default()));
                    let following = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    // Held to the end of this thread, which ends the stream with it.
                    let _stream = has_power_notices(std::env::consts::ARCH)
                        .then(|| follow_notices(notices.clone(), following.clone()));
                    loop {
                        // A panic in one sample leaves the last reading to go stale, which
                        // reads as missing; the sampler goes on (#2926).
                        let one = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let now = crate::daemon::now_ms();
                            let speed = pmset_therm().and_then(|t| parse_speed_limit(&t));
                            if smc.is_none() {
                                smc = smc::Smc::open();
                            }
                            let die = smc.as_ref().and_then(|s| s.die_c());
                            let per_min = following
                                .load(Ordering::SeqCst)
                                .then(|| notices.lock().ok().map(|mut n| n.per_min(now)))
                                .flatten();
                            let limited =
                                limited_now(smc.as_ref().and_then(|s| s.power_limited()), per_min);
                            tracker.update(now, speed, die, limited);
                            if let Ok(mut r) = out.lock() {
                                *r = Reading {
                                    notices_per_min: per_min,
                                    ..tracker.reading(now)
                                };
                            }
                        }));
                        if one.is_err() {
                            tracing::error!(
                                "the thermal sampler panicked; its reading will go stale"
                            );
                        }
                        if !crate::policyd::nap(&pause, std::time::Duration::from_secs(5)) {
                            break;
                        }
                    }
                });
            if let Ok(thread) = thread {
                track(thread);
            }
        }
        Arc::new(Sampler {
            reading: v,
            _stop: stop,
        })
    }

    fn get(&self) -> Reading {
        self.get_at(crate::daemon::now_ms())
    }

    /// The reading as of `now`: a stale one is missing, and says so once in the log.
    fn get_at(&self, now: u64) -> Reading {
        let r = self.reading.lock().map(|r| *r).unwrap_or_default();
        let f = r.fresh(now);
        if r.at_ms != 0 && f.at_ms == 0 {
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, Ordering::SeqCst) {
                tracing::error!(
                    age_ms = now.saturating_sub(r.at_ms),
                    "the thermal sampler has gone silent; the heat gate ignores its last reading"
                );
            }
        }
        f
    }
}

impl ThermalSource for Sampler {
    fn speed_pct(&self) -> Option<u32> {
        self.get().speed_pct
    }
    fn die_c(&self) -> Option<f32> {
        self.get().die_c
    }
    fn limited_ms(&self) -> Option<u64> {
        self.get().limited_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speed_limit_is_read_from_pmset() {
        let t = "Note: No thermal warning level has been recorded\n\
                 Note: No performance warning level has been recorded\n\
                 2026-11-18 12:27:59 -0800 CPU Power notify\n\
                 \tCPU_Scheduler_Limit \t= 100\n\
                 \tCPU_Available_CPUs \t= 36\n\
                 \tCPU_Speed_Limit \t= 27\n";
        assert_eq!(parse_speed_limit(t), Some(27));
        assert_eq!(parse_speed_limit("nothing here\n"), None);
    }

    #[test]
    fn the_pressure_level_is_read_from_notifyutil() {
        assert_eq!(
            parse_pressure_level("com.apple.system.thermalpressurelevel 1\n"),
            Some(1)
        );
        assert_eq!(
            parse_pressure_level("com.apple.system.thermalpressurelevel 3"),
            Some(3)
        );
        assert_eq!(parse_pressure_level("other 3\n"), None);
        assert_eq!(parse_pressure_level(""), None);
    }

    #[test]
    fn power_limit_notices_are_counted_over_the_last_minute() {
        let mut r = NoticeRate::default();
        for t in 0..40 {
            r.add(t * 1_000);
        }
        assert_eq!(r.per_min(39_000), 40);
        // At 70 s the first ten (0-10 s) have left the window.
        assert_eq!(r.per_min(70_000), 29);
        assert_eq!(r.per_min(200_000), 0);
    }

    #[test]
    fn only_an_intel_mac_is_watched_for_power_limit_notices() {
        assert!(has_power_notices("x86_64"));
        assert!(!has_power_notices("aarch64"));
        // Not watched reads as no count, which leaves the SMC's own answer standing.
        assert_eq!(limited_now(Some(true), None), Some(true));
        assert_eq!(limited_now(None, None), None);
    }

    #[test]
    fn a_storm_of_notices_counts_as_power_limited_even_when_the_smc_says_not() {
        assert_eq!(limited_now(None, None), None);
        assert_eq!(limited_now(Some(false), None), Some(false));
        assert_eq!(limited_now(Some(true), Some(0)), Some(true));
        assert_eq!(
            limited_now(Some(false), Some(PLIMIT_PER_MIN - 1)),
            Some(false)
        );
        assert_eq!(limited_now(Some(false), Some(PLIMIT_PER_MIN)), Some(true));
        assert_eq!(limited_now(None, Some(250)), Some(true));
    }

    #[cfg(unix)]
    #[test]
    fn a_tied_command_ends_when_its_parent_lets_go_of_it() {
        let mut child = tied_to_parent(&["/bin/sleep", "600"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // The parent letting go: what its exit or a takeover's exec does to the pipe.
        drop(child.stdin.take());
        // Bounded so a regression fails instead of hanging; no duration is asserted.
        let mut ended = false;
        for _ in 0..600 {
            if child.try_wait().unwrap().is_some() {
                ended = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !ended {
            let _ = child.kill();
        }
        assert!(ended, "the command outlived its parent's pipe");
    }

    /// Bounded so a regression fails instead of hanging; no duration is asserted.
    #[cfg(unix)]
    fn ends(thread: &std::thread::JoinHandle<()>) -> bool {
        for _ in 0..600 {
            if thread.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        thread.is_finished()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_dropped_samplers_thread_ends() {
        let mut thread = None;
        let sampler = Sampler::start(|t| thread = Some(t));
        drop(sampler);
        assert!(ends(&thread.unwrap()), "the thread outlived its sampler");
    }

    #[cfg(unix)]
    #[test]
    fn a_followed_command_and_its_thread_end_when_let_go() {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Says one notice, then stays silent, as a quiet `log stream` does.
        let script = format!("echo {PLIMIT_NOTICE}; exec sleep 600");
        let cmd = ["/bin/sh", "-c", &script].map(String::from).to_vec();
        let rate = Arc::new(Mutex::new(NoticeRate::default()));
        let (following, thread) = follow(cmd, rate.clone(), on);
        for _ in 0..600 {
            if !rate.lock().unwrap().times.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!rate.lock().unwrap().times.is_empty(), "never followed");
        drop(following);
        // The thread ends only once the command has closed its output.
        assert!(ends(&thread.unwrap()), "the command outlived its follower");
    }

    #[test]
    fn a_low_reading_holds_for_the_hold_time() {
        let s: VecDeque<(u64, u32)> = [(0, 40), (30_000, 100), (55_000, 100)].into();
        assert_eq!(held_low(&s, 59_000, HOLD_MS), Some(40));
        assert_eq!(held_low(&s, 61_000, HOLD_MS), Some(100));
        assert_eq!(held_low(&VecDeque::new(), 0, HOLD_MS), None);
    }
}

#[cfg(test)]
mod stale_tests {
    use super::*;

    #[test]
    fn a_stale_hot_reading_is_missing_and_never_hot() {
        let warm = Reading {
            speed_pct: Some(10),
            die_c: Some(99.0),
            limited_ms: Some(u64::MAX),
            notices_per_min: Some(50),
            at_ms: 1_000,
        };
        let s = Sampler {
            reading: Arc::new(Mutex::new(warm)),
            _stop: std::sync::mpsc::channel().0,
        };
        // Fresh: still hot.
        assert_eq!(s.get_at(1_000 + 30_000).speed_pct, Some(10));
        // Older than a minute: the sampler is taken to be dead.
        let stale = s.get_at(1_000 + STALE_MS + 1);
        assert_eq!(stale, Reading::default());
        assert!(hot(stale.speed_pct, stale.die_c, stale.limited_ms, true, 50, 90).is_none());
    }
}
