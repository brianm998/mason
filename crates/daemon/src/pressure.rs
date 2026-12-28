// SPDX-License-Identifier: GPL-3.0-or-later

//! How hard an account is being pushed (task 2186): when a limit window runs out at the rate it
//! is filling, and what is left of a credits amount or an api budget. Pure: the clock and the
//! readings arrive as arguments, so the usage view and the provider proxy (routing) agree.

use mason_core::usage_text as words;

/// When a window reaches 100% at the rate it has been filling, in epoch seconds.
///
/// `current` is the window's newest reading, `(at, fraction 0..=1)`; `points` are its earlier
/// readings in the current window, oldest first (they may include `current`). The rate is taken
/// from the oldest point to `current`, as the trend text is. `None` when there is no earlier
/// point, the window is not rising, or it is already full (the window's state says so). Never
/// earlier than `now`.
pub fn runs_out_at(current: (u64, f64), points: &[(u64, f64)], now: u64) -> Option<u64> {
    let (at, u) = current;
    if !u.is_finite() || u >= 1.0 {
        return None;
    }
    let first = points.iter().find(|p| p.0 < at)?;
    let rise = u - first.1;
    if !(rise.is_finite() && rise > 0.0) {
        return None;
    }
    // Seconds to go at the rate `rise` over the time since the oldest point.
    let left = ((1.0 - u) * (at - first.0) as f64 / rise).round();
    if !left.is_finite() || left > u64::MAX as f64 / 2.0 {
        return None;
    }
    Some((at + left as u64).max(now))
}

/// "at this rate: limit in ~2 h 10 m, before the reset" (or "after the reset"; without a known
/// reset, no clause).
pub fn runs_out_text(now: u64, runs_out: u64, resets_at: Option<u64>) -> String {
    let mut t = format!(
        "at this rate: limit in ~{}",
        words::span(runs_out.saturating_sub(now))
    );
    match resets_at {
        Some(r) if runs_out < r => t += ", before the reset",
        Some(_) => t += ", after the reset",
        None => {}
    }
    t
}

/// The readings of one window that belong to its current period: those at or after
/// `resets_at - length_secs` when both are known, else all of them.
pub fn current_period(
    points: &[(u64, f64)],
    resets_at: Option<u64>,
    length_secs: Option<u64>,
) -> Vec<(u64, f64)> {
    let start = match (resets_at, length_secs) {
        (Some(r), Some(l)) => r.saturating_sub(l),
        _ => 0,
    };
    points.iter().copied().filter(|p| p.0 >= start).collect()
}

/// What is left of an amount after `spent`, never below 0.
pub fn left(amount: f64, spent: f64) -> f64 {
    (amount - spent).max(0.0)
}

/// A credits account's cycle at `now`: (dollars spent this cycle, credit left, epoch seconds
/// the next cycle starts). `runs` are `(at, cost)` of the account's reported costs; only those in the cycle
/// that holds `now` count.
pub fn credits(now: u64, cycle_day: u8, amount: f64, runs: &[(u64, f64)]) -> (f64, f64, u64) {
    let start = crate::usage::cycle_start(now, cycle_day);
    let spent: f64 = runs.iter().filter(|r| r.0 >= start).map(|r| r.1).sum();
    (
        spent,
        left(amount, spent),
        crate::usage::next_cycle(now, cycle_day),
    )
}

/// Spend starts at zero on reset. Compare that reading to the cumulative spend at
/// `now` so the projection uses the full cycle to date, including idle time.
pub fn spend_window(
    label: &str,
    now: u64,
    start: u64,
    next: u64,
    amount: f64,
    runs: &[(u64, f64)],
) -> crate::proxy::WindowLoad {
    let spent: f64 = runs
        .iter()
        .filter(|r| (start..=now).contains(&r.0))
        .map(|r| r.1)
        .sum();
    let used = spent / amount;
    crate::proxy::WindowLoad {
        label: label.into(),
        used,
        resets_in: Some(next - now),
        length_secs: Some(next - start),
        runs_out_in: runs_out_at((now, used), &[(start, 0.0)], now).map(|at| at - now),
    }
}

/// A credits account's prepaid amount as the one limit window routing sees: the fraction spent
/// this cycle, the seconds to the next cycle, and, at the cycle's average rate so far, the
/// seconds until the amount is gone. A credits account reports spend, not utilization, so this
/// gives `balanced` and the threshold modes the same pressure figures a plan's windows give.
pub fn credit_window(now: u64, cycle_day: u8, amount: f64, spent: f64) -> crate::proxy::WindowLoad {
    let start = crate::usage::cycle_start(now, cycle_day);
    let next = crate::usage::next_cycle(now, cycle_day);
    let used = if amount > 0.0 {
        (spent / amount).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let elapsed = now.saturating_sub(start);
    let runs_out_in = (spent > 0.0 && spent < amount && elapsed > 0)
        .then(|| ((amount - spent) / (spent / elapsed as f64)).round() as u64);
    crate::proxy::WindowLoad {
        label: "credits".into(),
        used,
        resets_in: Some(next.saturating_sub(now)),
        runs_out_in,
        length_secs: Some(next.saturating_sub(start)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_800_000_000;

    #[test]
    fn a_spend_cycle_reads_as_a_window_with_its_used_fraction_and_length() {
        let window =
            |runs: &[(u64, f64)]| spend_window("credit cycle", T, T - 650, T + 350, 100.0, runs);
        let w = window(&[(T - 651, 99.0), (T - 650, 40.0), (T, 25.0)]);
        assert_eq!(w.used, 0.65);
        assert_eq!(w.length_secs, Some(1000));
        assert_eq!(w.elapsed(), Some(0.65));
        assert_eq!(w.pace(), Some(0.0));
        assert_eq!(w.runs_out_in, Some(350));
        assert_eq!(window(&[]).used, 0.0);
        assert_eq!(window(&[]).runs_out_in, None);
        assert!(window(&[(T, 101.0)]).used > 1.0);
        assert!(window(&[(T, 80.0)]).pressures());
    }

    #[test]
    fn no_trend_means_no_projection() {
        // One reading only.
        assert_eq!(runs_out_at((T, 0.4), &[(T, 0.4)], T), None);
        assert_eq!(runs_out_at((T, 0.4), &[], T), None);
        // Flat.
        assert_eq!(runs_out_at((T, 0.4), &[(T - 3600, 0.4), (T, 0.4)], T), None);
    }

    #[test]
    fn a_falling_window_never_runs_out() {
        assert_eq!(runs_out_at((T, 0.2), &[(T - 3600, 0.5), (T, 0.2)], T), None);
    }

    #[test]
    fn a_rising_window_runs_out_at_its_rate() {
        // 20 points an hour from 40%: 60 points left, 3 hours.
        let pts = [(T - 3600, 0.2), (T - 1800, 0.3), (T, 0.4)];
        assert_eq!(runs_out_at((T, 0.4), &pts, T), Some(T + 3 * 3600));
        // Asked later than the reading: counted from the reading, not from now.
        assert_eq!(runs_out_at((T, 0.4), &pts, T + 600), Some(T + 3 * 3600));
        // A reading so old the projection is already past: now.
        assert_eq!(
            runs_out_at((T, 0.4), &pts, T + 5 * 3600),
            Some(T + 5 * 3600)
        );
    }

    #[test]
    fn a_full_window_is_not_projected() {
        assert_eq!(runs_out_at((T, 1.0), &[(T - 3600, 0.5), (T, 1.0)], T), None);
        assert_eq!(runs_out_at((T, 1.2), &[(T - 3600, 0.5)], T), None);
    }

    #[test]
    fn the_text_says_whether_it_beats_the_reset() {
        assert_eq!(
            runs_out_text(T, T + 2 * 3600, Some(T + 3 * 3600)),
            "at this rate: limit in ~2 h 0 m, before the reset"
        );
        assert_eq!(
            runs_out_text(T, T + 2 * 3600, Some(T + 3600)),
            "at this rate: limit in ~2 h 0 m, after the reset"
        );
        assert_eq!(
            runs_out_text(T, T + 600, None),
            "at this rate: limit in ~10 min"
        );
    }

    #[test]
    fn only_the_current_period_counts() {
        let pts = [(T - 7200, 0.9), (T - 1800, 0.1), (T, 0.3)];
        // A 5-hour window resetting in 4 h began an hour ago.
        let cur = current_period(&pts, Some(T + 4 * 3600), Some(5 * 3600));
        assert_eq!(cur, vec![(T - 1800, 0.1), (T, 0.3)]);
        assert_eq!(current_period(&pts, None, Some(18000)).len(), 3);
    }

    #[test]
    fn credit_left_and_the_cycle_reset_cross_a_month_end() {
        // 2027-01-31 12:00 UTC, cycle day 28: the cycle began 2027-01-28, the next is 2027-02-28.
        let now = 1_801_396_800;
        let jan28 = 1_801_094_400;
        let feb28 = 1_803_772_800;
        let runs = [
            (jan28 - 60, 50.0), // the cycle before: not counted
            (jan28, 10.0),
            (now - 60, 15.5),
        ];
        assert_eq!(credits(now, 28, 100.0, &runs), (25.5, 74.5, feb28));
        // Spent past the amount: 0, never below.
        assert_eq!(credits(now, 28, 20.0, &runs), (25.5, 0.0, feb28));
        // Cycle day 1 on the same date: the January cycle, reset on 2027-02-01.
        assert_eq!(credits(now, 1, 100.0, &runs).2, 1_801_440_000);
        // 2027-03-01, cycle day 28: still February's cycle, next 2027-03-28.
        let mar1 = 1_803_902_400;
        assert_eq!(
            credits(mar1, 28, 100.0, &[(feb28, 5.0)]),
            (5.0, 95.0, 1_806_192_000)
        );
    }

    #[test]
    fn left_floors_at_zero() {
        assert_eq!(left(200.0, 50.0), 150.0);
        assert_eq!(left(200.0, 250.0), 0.0);
    }

    #[test]
    fn a_credits_window_is_the_share_spent_and_runs_out_at_the_cycle_rate() {
        const DAY: u64 = 86_400;
        let start = crate::usage::cycle_start(T, 1);
        let now = start + 10 * DAY;
        // $20 of $100 in 10 days: $2 a day, 40 days to go for the other $80.
        let w = credit_window(now, 1, 100.0, 20.0);
        assert_eq!(w.label, "credits");
        assert!((w.used - 0.2).abs() < 1e-9);
        assert_eq!(w.runs_out_in, Some(40 * DAY));
        assert_eq!(w.resets_in, Some(crate::usage::next_cycle(now, 1) - now));
        assert_eq!(
            w.length_secs,
            Some(crate::usage::next_cycle(now, 1) - start)
        );
        // The amount outlasts the cycle: no pressure.
        assert!(!w.pressures());
        // $80 in 10 days: gone in 2.5 days, before the cycle ends.
        let w = credit_window(now, 1, 100.0, 80.0);
        assert_eq!(w.runs_out_in, Some(DAY * 5 / 2));
        assert!(w.pressures());
    }

    #[test]
    fn a_credits_window_with_nothing_spent_or_all_spent_has_no_projection() {
        let now = crate::usage::cycle_start(T, 1) + 86_400;
        let w = credit_window(now, 1, 100.0, 0.0);
        assert_eq!((w.used, w.runs_out_in), (0.0, None));
        let w = credit_window(now, 1, 100.0, 150.0);
        assert_eq!((w.used, w.runs_out_in), (1.0, None));
        assert!(credit_window(now, 1, 0.0, 0.0).used >= 1.0);
    }
}
