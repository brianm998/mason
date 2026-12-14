// SPDX-License-Identifier: GPL-3.0-or-later
//! Clock text for a person, in their time zone. Pure: the caller passes the zone's offset from
//! UTC in minutes *at the instant being formatted* (so a time across a DST change is right).
//! At offset 0 the text says " UTC", so a machine that really is on UTC still says so.

const DAY_MS: i64 = 86_400_000;
const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

fn local(ms: u64, tz_min: i32) -> (i64, i64) {
    let l = ms as i64 + i64::from(tz_min) * 60_000;
    (l.div_euclid(DAY_MS), l.rem_euclid(DAY_MS) / 60_000)
}

fn suffix(tz_min: i32) -> &'static str {
    if tz_min == 0 {
        " UTC"
    } else {
        ""
    }
}

/// "15:00" (or "15:00 UTC" at offset 0).
pub fn hm(ms: u64, tz_min: i32) -> String {
    let (_, m) = local(ms, tz_min);
    format!("{:02}:{:02}{}", m / 60, m % 60, suffix(tz_min))
}

/// "Tue 09:00" (or "Tue 09:00 UTC" at offset 0).
pub fn day_hm(ms: u64, tz_min: i32) -> String {
    let (d, m) = local(ms, tz_min);
    format!(
        "{} {:02}:{:02}{}",
        DAYS[d.rem_euclid(7) as usize],
        m / 60,
        m % 60,
        suffix(tz_min)
    )
}

/// "2026-12-13 10:00" (or "2026-12-13 10:00 UTC" at offset 0).
pub fn date_hm(ms: u64, tz_min: i32) -> String {
    let (days, m) = local(ms, tz_min);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!(
        "{y:04}-{mo:02}-{d:02} {:02}:{:02}{}",
        m / 60,
        m % 60,
        suffix(tz_min)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-13 15:00:00 UTC, a Sunday.
    const AT: u64 = 1_797_174_000_000;

    #[test]
    fn hm_follows_the_offset() {
        assert_eq!(hm(AT, 0), "15:00 UTC");
        assert_eq!(hm(AT, 60), "16:00");
        assert_eq!(hm(AT, -480), "07:00");
        assert_eq!(hm(AT, 330), "20:30");
    }

    #[test]
    fn day_hm_crosses_the_day() {
        assert_eq!(day_hm(AT, 0), "Sun 15:00 UTC");
        assert_eq!(day_hm(AT, 540), "Mon 00:00");
        assert_eq!(day_hm(AT, -900), "Sun 00:00");
        assert_eq!(day_hm(AT, -901), "Sat 23:59");
        assert_eq!(day_hm(0, 0), "Thu 00:00 UTC");
    }

    #[test]
    fn date_hm_crosses_month_and_year() {
        assert_eq!(date_hm(AT, 0), "2026-12-13 15:00 UTC");
        assert_eq!(date_hm(AT, -480), "2026-12-13 07:00");
        assert_eq!(date_hm(AT, 330), "2026-12-13 20:30");
        // 2026-12-31 23:00 UTC at +60 is 2027-01-01 00:00.
        assert_eq!(
            date_hm(AT + 18 * 86_400_000 + 8 * 3_600_000, 60),
            "2027-01-01 00:00"
        );
    }

    #[test]
    fn an_offset_across_a_dst_change_is_the_callers_to_pass() {
        // US Pacific: 2026-03-08 09:59 UTC is 01:59 PST (-480); 10:00 UTC is 03:00 PDT (-420).
        let before = 1_772_963_940_000;
        assert_eq!(date_hm(before, -480), "2026-03-08 01:59");
        assert_eq!(date_hm(before + 60_000, -420), "2026-03-08 03:00");
    }
}
