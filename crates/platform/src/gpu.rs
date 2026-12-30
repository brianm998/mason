// SPDX-License-Identifier: GPL-3.0-or-later

//! What the GPU does, and for which process, read from the IORegistry with `ioreg` (task 4743).
//! No root is needed. macOS only: elsewhere [`read`] answers `None`.
//!
//! One call gives both figures: the accelerator's `Device Utilization %` and, among its user
//! clients, `accumulatedGPUTime` (nanoseconds) per `"pid N, name"`.

use std::collections::BTreeMap;
use std::time::Duration;

/// One reading.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// Accumulated GPU time in nanoseconds per process that has a GPU client.
    pub per_pid: BTreeMap<u32, u64>,
    /// The machine's `Device Utilization %` (the busiest accelerator), when it says.
    pub utilization: Option<f64>,
}

/// Parse the text of `ioreg -r -c IOAccelerator -d 2 -w0 -l`. A process with several clients
/// gets the sum of all their `AppUsage` entries.
pub fn parse(text: &str) -> Reading {
    let mut r = Reading::default();
    // Each registry entry begins with `+-o`; a client's creator and usage are in one entry.
    for entry in text.split("+-o ") {
        for u in numbers_after(entry, "\"Device Utilization %\"=") {
            let u = u as f64;
            r.utilization = Some(r.utilization.map_or(u, |m: f64| m.max(u)));
        }
        let Some(pid) = entry
            .split_once("\"IOUserClientCreator\" = \"pid ")
            .and_then(|(_, rest)| rest.split(',').next())
            .and_then(|n| n.trim().parse::<u32>().ok())
        else {
            continue;
        };
        let spent =
            numbers_after(entry, "\"accumulatedGPUTime\"=").fold(0u64, |a, b| a.saturating_add(b));
        let total = r.per_pid.entry(pid).or_default();
        *total = total.saturating_add(spent);
    }
    r
}

fn numbers_after<'a>(text: &'a str, key: &'a str) -> impl Iterator<Item = u64> + 'a {
    text.split(key).skip(1).filter_map(|rest| {
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest[..end].parse().ok()
    })
}

/// The share (0 to 1) of the GPU that the accumulated time `before` to `after` over `wall_ns`
/// stands for. `None` when the counter went down (a client went away) or no time passed.
pub fn share(before: u64, after: u64, wall_ns: u64) -> Option<f64> {
    if wall_ns == 0 {
        return None;
    }
    let spent = after.checked_sub(before)?;
    Some((spent as f64 / wall_ns as f64).min(1.0))
}

/// Read now, giving up after `limit`. `None` where it cannot be read.
#[cfg(target_os = "macos")]
pub fn read(limit: Duration) -> Option<Reading> {
    let out = crate::net::output_within(
        std::process::Command::new("/usr/sbin/ioreg").args([
            "-r",
            "-c",
            "IOAccelerator",
            "-d",
            "2",
            "-w0",
            "-l",
        ]),
        limit,
    )?;
    let r = parse(&out);
    (r != Reading::default()).then_some(r)
}

/// Not available here.
#[cfg(not(target_os = "macos"))]
pub fn read(_limit: Duration) -> Option<Reading> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // Cut from `ioreg -r -c IOAccelerator -d 2 -w0 -l` on an Apple Silicon Mac.
    const CAPTURE: &str = r#"+-o AGXAcceleratorG17X  <class AGXAcceleratorG17X, id 0x100000e60, registered, matched, active, busy 0, retain 110>
  | {
  |   "PerformanceStatistics" = {"Tiler Utilization %"=0,"Device Utilization %"=61,"Alloc system memory"=69199577088}
  | }
  |
  +-o AGXDeviceUserClient  <class AGXDeviceUserClient, id 0x100001b5a, !registered, !matched, active, busy 0, retain 5>
  |   {
  |     "AppUsage" = ({"API"="Metal","lastSubmittedTime"=140512640998000,"accumulatedGPUTime"=2000},{"API"="Metal","lastSubmittedTime"=135327070444583,"accumulatedGPUTime"=30})
  |     "IOUserClientCreator" = "pid 187, WindowServer"
  |     "CommandQueueCount" = 2
  |   }
  |
  +-o AGXDeviceUserClient  <class AGXDeviceUserClient, id 0x100001cf9, !registered, !matched, active, busy 0, retain 5>
  |   {
  |     "AppUsage" = ()
  |     "IOUserClientCreator" = "pid 593, MenuBarAgent"
  |   }
  |
  +-o AGXDeviceUserClient  <class AGXDeviceUserClient, id 0x100001cfa, !registered, !matched, active, busy 0, retain 5>
      {
        "AppUsage" = ({"API"="Metal","lastSubmittedTime"=5,"accumulatedGPUTime"=4})
        "IOUserClientCreator" = "pid 187, WindowServer"
      }
"#;

    #[test]
    fn the_gpu_clients_of_a_capture_parse() {
        let r = parse(CAPTURE);
        assert_eq!(r.utilization, Some(61.0));
        assert_eq!(r.per_pid, BTreeMap::from([(187, 2034), (593, 0)]));
        // A process that went away is in neither place.
        assert!(!r.per_pid.contains_key(&640));
        assert_eq!(parse("nothing here"), Reading::default());
    }

    #[test]
    fn the_share_between_two_readings() {
        assert_eq!(share(1_000, 1_700, 1_000), Some(0.7));
        assert_eq!(share(1_000, 1_000, 1_000), Some(0.0));
        assert_eq!(share(1_000, 900, 1_000), None);
        assert_eq!(share(0, 5, 0), None);
        assert_eq!(share(0, 5_000, 1_000), Some(1.0));
    }
}
