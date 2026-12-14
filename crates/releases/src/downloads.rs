// SPDX-License-Identifier: GPL-3.0-or-later

//! Release downloads, the pure part: which train a GitHub release tag belongs to, and which
//! platform an asset serves (release-downloads series D2, docs/releases.md). No I/O.

use crate::config::Config;
use crate::pattern::match_tag;
use regex::Regex;

/// What a GitHub release tag is, for the downloads views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseClass {
    /// Matches a train's `tag` (`legacy: false`) or one of its `legacy_tags`.
    Train {
        train: String,
        version: String,
        build: Option<u64>,
        legacy: bool,
    },
    /// A version-like tag of a project that has no train config.
    Versioned { version: String },
    /// Anything else (CI data, prebuilt libraries).
    Other,
}

/// Classify `tag`. With a config that has trains only those patterns count; with no config
/// (or none with trains) a version-like tag does.
pub fn classify_tag(cfg: Option<&Config>, tag: &str) -> ReleaseClass {
    match cfg {
        Some(c) if !c.trains.is_empty() => {
            for t in &c.trains {
                let pats =
                    std::iter::once((&t.tag, false)).chain(t.legacy_tags.iter().map(|l| (l, true)));
                for (pat, legacy) in pats {
                    if let Some(m) = match_tag(pat, tag) {
                        return ReleaseClass::Train {
                            train: m.train.unwrap_or_else(|| t.name.clone()),
                            version: m.version,
                            build: m.build,
                            legacy,
                        };
                    }
                }
            }
            ReleaseClass::Other
        }
        _ => match versioned(tag) {
            Some(version) => ReleaseClass::Versioned { version },
            None => ReleaseClass::Other,
        },
    }
}

fn versioned(tag: &str) -> Option<String> {
    let re = Regex::new(r"^(?:[A-Za-z0-9_.-]*[/\-v])?(\d+\.\d+(?:\.\d+)?)(?:[-+_.].*)?$").ok()?;
    Some(re.captures(tag)?.get(1)?.as_str().to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
    Other,
}

impl Platform {
    /// `macos`, `windows`, `linux` or `other`.
    pub fn parse(s: &str) -> Option<Platform> {
        Some(match s {
            "macos" => Platform::MacOs,
            "windows" => Platform::Windows,
            "linux" => Platform::Linux,
            "other" => Platform::Other,
            _ => return None,
        })
    }
}

/// `[train.assets] platforms`: an asset name glob and the platform it serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformRule {
    pub glob: String,
    pub platform: Platform,
}

/// `*` matches any run of characters, `?` one character; case-sensitive.
pub(crate) fn glob_match(glob: &str, name: &str) -> bool {
    let g: Vec<char> = glob.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut gi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if gi < g.len() && (g[gi] == '?' || g[gi] == n[ni]) {
            gi += 1;
            ni += 1;
        } else if gi < g.len() && g[gi] == '*' {
            star = Some(gi);
            mark = ni;
            gi += 1;
        } else if let Some(s) = star {
            gi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    g[gi..].iter().all(|c| *c == '*')
}

/// The platform an asset serves: the first matching override, else a guess from its name.
pub fn platform_of(asset_name: &str, overrides: &[PlatformRule]) -> Platform {
    if let Some(r) = overrides.iter().find(|r| glob_match(&r.glob, asset_name)) {
        return r.platform;
    }
    let n = asset_name.to_lowercase();
    let has = |xs: &[&str]| xs.iter().any(|x| n.contains(x));
    if has(&[".pkg", ".dmg", "macos", "darwin"]) {
        Platform::MacOs
    } else if has(&[".exe", ".msi", "windows", "win64"]) {
        Platform::Windows
    } else if has(&[".deb", ".rpm", ".appimage", "linux"]) {
        Platform::Linux
    } else {
        Platform::Other
    }
}

// ---- totals and buckets (release-downloads series D3) ----------------------------------

use std::collections::{BTreeMap, HashMap};

const DAY_MS: u64 = 86_400_000;

/// One stored snapshot row of an asset's cumulative count (D1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snap {
    pub repo: String,
    pub release_id: u64,
    pub tag: String,
    /// ms since the epoch; 0 when GitHub gave none.
    pub published_at: u64,
    pub asset_id: u64,
    pub asset_name: String,
    pub count: u64,
    pub seen_at: u64,
}

/// The width of a bucket, in the local days the caller's offset defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grain {
    Day,
    /// ISO weeks, starting on Monday.
    Week,
    Month,
}

impl Grain {
    pub fn parse(s: &str) -> Option<Grain> {
        Some(match s {
            "day" => Grain::Day,
            "week" => Grain::Week,
            "month" => Grain::Month,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Grain::Day => "day",
            Grain::Week => "week",
            Grain::Month => "month",
        }
    }
}

/// What a tag is and how its assets map to platforms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classified {
    pub class: ReleaseClass,
    pub overrides: Vec<PlatformRule>,
}

pub struct Opts<'a> {
    pub grain: Grain,
    /// Keep `Other` releases.
    pub other: bool,
    pub train: Option<&'a str>,
    /// Only the release with this tag (whatever its class).
    pub release: Option<&'a str>,
    /// Bucket rows before this time (ms) are left out; totals are not affected.
    pub since: u64,
    /// The last poll time (ms): the end of the 7 and 30 day windows.
    pub as_of: u64,
    /// The local offset from UTC in minutes: days, weeks and months begin at local midnight.
    pub tz_min: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetRow {
    pub asset_id: u64,
    pub name: String,
    pub platform: Platform,
    pub total: u64,
    pub before_tracking: u64,
    pub since_tracking: u64,
    /// `(total - before_tracking) - since_tracking`: what falling counts took off.
    pub corrections: i64,
    pub lowered: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseRow {
    pub release_id: u64,
    pub repo: String,
    pub tag: String,
    pub class: ReleaseClass,
    /// `YYYY-MM-DD` (UTC), empty when GitHub gave none.
    pub published: String,
    pub total: u64,
    pub before_tracking: u64,
    pub since_tracking: u64,
    pub corrections: i64,
    pub last_7d: u64,
    pub last_30d: u64,
    pub lowered: u64,
    pub assets: Vec<AssetRow>,
}

/// Downloads gained in one bucket, by platform (macos, windows, linux, other).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    /// `YYYY-MM-DD`: the day, the Monday, or the first of the month.
    pub start: String,
    pub by_platform: [u64; 4],
}

impl Bucket {
    pub fn total(&self) -> u64 {
        self.by_platform.iter().sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Report {
    pub releases: Vec<ReleaseRow>,
    pub buckets: Vec<Bucket>,
    /// Current totals of the shown releases, by platform.
    pub platforms: [u64; 4],
    pub before_tracking: u64,
    /// The earliest repo tracking start (ms), when there is a snapshot.
    pub tracking_since: Option<u64>,
    pub notes: Vec<String>,
}

pub fn platform_index(p: Platform) -> usize {
    match p {
        Platform::MacOs => 0,
        Platform::Windows => 1,
        Platform::Linux => 2,
        Platform::Other => 3,
    }
}

/// Days since 1970-01-01 to (year, month, day).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

fn ymd(days: i64) -> String {
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The local day number (days since 1970-01-01) of `ms` at offset `tz_min`.
fn local_day(ms: u64, tz_min: i32) -> i64 {
    (ms as i64 + i64::from(tz_min) * 60_000).div_euclid(DAY_MS as i64)
}

/// The `YYYY-MM-DD` start of the bucket that holds `ms`, in local days.
pub fn bucket_start(ms: u64, grain: Grain, tz_min: i32) -> String {
    let days = local_day(ms, tz_min);
    match grain {
        Grain::Day => ymd(days),
        // 1970-01-01 was a Thursday, three days after a Monday.
        Grain::Week => ymd(days - (days + 3).rem_euclid(7)),
        Grain::Month => {
            let (y, m, _) = civil(days);
            format!("{y:04}-{m:02}-01")
        }
    }
}

/// The local date of `ms` as `YYYY-MM-DD`.
pub fn date_of(ms: u64, tz_min: i32) -> String {
    ymd(local_day(ms, tz_min))
}

/// Totals, tracked gains and buckets from the snapshot rows of one project. `starts` is each
/// repo's tracking start (its first poll, ms). An asset first seen then keeps its first count
/// as `before_tracking`; one first seen later is new, so all its downloads are tracked. A step
/// where a count falls is clamped to 0 and counted in `lowered`.
pub fn report(
    snaps: &[Snap],
    starts: &HashMap<String, u64>,
    classify: &dyn Fn(&str) -> Classified,
    o: &Opts,
) -> Report {
    let mut by_asset: BTreeMap<(&str, u64), Vec<&Snap>> = BTreeMap::new();
    for s in snaps {
        by_asset.entry((&s.repo, s.asset_id)).or_default().push(s);
    }
    let mut rels: BTreeMap<(String, u64), ReleaseRow> = BTreeMap::new();
    let mut classes: HashMap<(String, u64), Classified> = HashMap::new();
    let mut buckets: BTreeMap<String, [u64; 4]> = BTreeMap::new();
    let mut notes = vec![];
    for ((repo, _), mut rows) in by_asset {
        rows.sort_by_key(|s| s.seen_at);
        let (first, last) = (rows[0], rows[rows.len() - 1]);
        let key = (repo.to_string(), last.release_id);
        let cl = classes
            .entry(key.clone())
            .or_insert_with(|| classify(&last.tag))
            .clone();
        let shown = match (o.release, &cl.class) {
            (Some(t), _) => t == last.tag,
            (None, ReleaseClass::Other) => o.other && o.train.is_none(),
            (None, ReleaseClass::Train { train, .. }) => o.train.is_none_or(|t| t == train),
            (None, ReleaseClass::Versioned { .. }) => o.train.is_none(),
        };
        if !shown {
            continue;
        }
        let start = starts.get(repo).copied().unwrap_or(first.seen_at);
        let (before, mut prev) = if first.seen_at <= start {
            (first.count, first.count)
        } else {
            (0, 0)
        };
        let platform = platform_of(&last.asset_name, &cl.overrides);
        let (mut since, mut lowered, mut d7, mut d30) = (0u64, 0u64, 0u64, 0u64);
        let steps = rows.iter().skip(usize::from(first.seen_at <= start));
        for s in steps {
            let step = if s.count >= prev {
                s.count - prev
            } else {
                lowered += 1;
                0
            };
            prev = s.count;
            since += step;
            if s.seen_at + 7 * DAY_MS > o.as_of {
                d7 += step;
            }
            if s.seen_at + 30 * DAY_MS > o.as_of {
                d30 += step;
            }
            if step > 0 && s.seen_at >= o.since {
                buckets
                    .entry(bucket_start(s.seen_at, o.grain, o.tz_min))
                    .or_default()[platform_index(platform)] += step;
            }
        }
        let total = last.count;
        let corrections = (total as i64 - before as i64) - since as i64;
        if lowered > 0 {
            notes.push(format!(
                "{} of {}: the count fell {lowered} time(s); a fall is not counted as a negative download",
                last.asset_name, last.tag
            ));
        }
        let r = rels.entry(key).or_insert_with(|| ReleaseRow {
            release_id: last.release_id,
            repo: repo.to_string(),
            tag: last.tag.clone(),
            class: cl.class.clone(),
            published: if last.published_at == 0 {
                String::new()
            } else {
                date_of(last.published_at, o.tz_min)
            },
            total: 0,
            before_tracking: 0,
            since_tracking: 0,
            corrections: 0,
            last_7d: 0,
            last_30d: 0,
            lowered: 0,
            assets: vec![],
        });
        r.total += total;
        r.before_tracking += before;
        r.since_tracking += since;
        r.corrections += corrections;
        r.last_7d += d7;
        r.last_30d += d30;
        r.lowered += lowered;
        r.assets.push(AssetRow {
            asset_id: last.asset_id,
            name: last.asset_name.clone(),
            platform,
            total,
            before_tracking: before,
            since_tracking: since,
            corrections,
            lowered,
        });
    }
    let mut releases: Vec<ReleaseRow> = rels.into_values().collect();
    releases.sort_by(|a, b| {
        b.published
            .cmp(&a.published)
            .then_with(|| a.tag.cmp(&b.tag))
    });
    let mut platforms = [0u64; 4];
    let mut before_tracking = 0;
    for r in &releases {
        before_tracking += r.before_tracking;
        for a in &r.assets {
            platforms[platform_index(a.platform)] += a.total;
        }
    }
    Report {
        releases,
        buckets: buckets
            .into_iter()
            .map(|(start, by_platform)| Bucket { start, by_platform })
            .collect(),
        platforms,
        before_tracking,
        tracking_since: starts.values().copied().min(),
        notes,
    }
}

// ---- numbers for the views (release-downloads series D4) ---------------------------------

/// How many distinct releases of `snaps` are classed `Other`: the ones a view leaves out unless
/// it is asked for them.
pub fn hidden_other(snaps: &[Snap], classify: &dyn Fn(&str) -> Classified) -> u32 {
    let mut seen: BTreeMap<(&str, u64), &str> = BTreeMap::new();
    for s in snaps {
        seen.insert((&s.repo, s.release_id), &s.tag);
    }
    seen.values()
        .filter(|t| matches!(classify(t).class, ReleaseClass::Other))
        .count() as u32
}

/// The 30 local days ending with the day of `as_of`, oldest first, from day buckets.
pub fn daily_30(day_buckets: &[Bucket], as_of: u64, tz_min: i32) -> Vec<u32> {
    let today = local_day(as_of, tz_min);
    (0..30)
        .map(|i| {
            let start = ymd(today - 29 + i);
            day_buckets
                .iter()
                .find(|b| b.start == start)
                .map_or(0, |b| b.total() as u32)
        })
        .collect()
}

/// Downloads gained in the local day, week (from Monday) and month that hold `as_of`, from
/// day buckets.
pub fn period_totals(day_buckets: &[Bucket], as_of: u64, tz_min: i32) -> (u64, u64, u64) {
    let (day, week, month) = (
        bucket_start(as_of, Grain::Day, tz_min),
        bucket_start(as_of, Grain::Week, tz_min),
        bucket_start(as_of, Grain::Month, tz_min),
    );
    let sum = |from: &str| -> u64 {
        day_buckets
            .iter()
            .filter(|b| b.start.as_str() >= from && b.start <= day)
            .map(Bucket::total)
            .sum()
    };
    (sum(&day), sum(&week), sum(&month))
}

/// The first ms of the local day 29 days before the day of `as_of`: where `daily_30` starts.
pub fn daily_30_since(as_of: u64, tz_min: i32) -> u64 {
    let off = i64::from(tz_min) * 60_000;
    ((local_day(as_of, tz_min) - 29).max(0) * DAY_MS as i64 - off).max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;

    const STAR: &str = include_str!("../tests/fixtures/valid-star.toml");
    const TAGS: [&str; 5] = [
        "release/0.3.1",
        "release/0.8.1-tag",
        "release/0.12.7",
        "release/1.0.0",
        "release/0.9.0",
    ];
    const OTHERS: [&str; 3] = ["test-data", "opencv-prebuilt", "ci-assets"];

    #[test]
    fn versioned_without_config() {
        for t in TAGS {
            assert!(
                matches!(classify_tag(None, t), ReleaseClass::Versioned { .. }),
                "{t}"
            );
        }
        assert_eq!(
            classify_tag(None, "release/0.8.1-tag"),
            ReleaseClass::Versioned {
                version: "0.8.1".into()
            }
        );
        assert_eq!(
            classify_tag(None, "v2.1.0"),
            ReleaseClass::Versioned {
                version: "2.1.0".into()
            }
        );
        for t in OTHERS {
            assert_eq!(classify_tag(None, t), ReleaseClass::Other, "{t}");
        }
    }

    #[test]
    fn trains_from_star_config() {
        let c = parse(STAR).unwrap();
        for t in ["release/0.3.1", "release/1.0.0"] {
            assert!(matches!(
                classify_tag(Some(&c), t),
                ReleaseClass::Train { legacy: true, .. }
            ));
        }
        assert_eq!(
            classify_tag(Some(&c), "release/1.0.1-4"),
            ReleaseClass::Train {
                train: "star".into(),
                version: "1.0.1".into(),
                build: Some(4),
                legacy: false
            }
        );
        for t in OTHERS {
            assert_eq!(classify_tag(Some(&c), t), ReleaseClass::Other);
        }
    }

    #[test]
    fn platforms() {
        use Platform::*;
        for (a, p) in [
            ("Star-Desktop-1.0.0.exe", Windows),
            ("Star-Desktop_1.0.0.dmg", MacOs),
            ("Star-Desktop_1.0.0_amd64.deb", Linux),
            ("star_app_1.0.0.pkg", MacOs),
            ("star_cli_1.0.0_windows_x64.zip", Windows),
            ("star_cli_1.0.0_windows_x64_setup.exe", Windows),
            ("ntar_app_0.3.2.pkg", MacOs),
            ("opencv-macos15-abc123.tar.gz", MacOs),
            ("data.bin", Other),
        ] {
            assert_eq!(platform_of(a, &[]), p, "{a}");
        }
        let o = [PlatformRule {
            glob: "star_cli_*".into(),
            platform: Linux,
        }];
        assert_eq!(platform_of("star_cli_1.0.0_windows_x64.zip", &o), Linux);
        assert_eq!(platform_of("star_app_1.0.0.pkg", &o), MacOs);
    }

    // ---- totals and buckets ----

    fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    fn at(y: i64, m: i64, d: i64, h: u64) -> u64 {
        days_from_civil(y, m, d) as u64 * DAY_MS + h * 3_600_000
    }

    fn snap(asset: u64, name: &str, release: u64, tag: &str, count: u64, seen: u64) -> Snap {
        Snap {
            repo: "o/r".into(),
            release_id: release,
            tag: tag.into(),
            published_at: at(2026, 11, 1, 0),
            asset_id: asset,
            asset_name: name.into(),
            count,
            seen_at: seen,
        }
    }

    fn run(snaps: &[Snap], start: u64, grain: Grain, other: bool, as_of: u64) -> Report {
        let starts = HashMap::from([("o/r".to_string(), start)]);
        let cl = |t: &str| Classified {
            class: classify_tag(None, t),
            overrides: vec![],
        };
        report(
            snaps,
            &starts,
            &cl,
            &Opts {
                grain,
                other,
                train: None,
                release: None,
                since: 0,
                as_of,
                tz_min: 0,
            },
        )
    }

    #[test]
    fn buckets_sum_to_the_tracked_gain_over_a_month_boundary() {
        let t0 = at(2026, 11, 29, 12);
        let snaps = [
            snap(1, "a.pkg", 10, "v1.0.0", 100, t0),
            snap(1, "a.pkg", 10, "v1.0.0", 105, at(2026, 11, 30, 3)),
            snap(1, "a.pkg", 10, "v1.0.0", 112, at(2026, 12, 1, 3)),
            snap(1, "a.pkg", 10, "v1.0.0", 115, at(2026, 12, 7, 3)),
            snap(2, "a.exe", 10, "v1.0.0", 40, t0),
            snap(2, "a.exe", 10, "v1.0.0", 42, at(2026, 12, 2, 3)),
        ];
        for g in [Grain::Day, Grain::Week, Grain::Month] {
            let r = run(&snaps, t0, g, false, at(2026, 12, 7, 4));
            let rel = &r.releases[0];
            assert_eq!(
                (
                    rel.total,
                    rel.before_tracking,
                    rel.since_tracking,
                    rel.corrections
                ),
                (157, 140, 17, 0)
            );
            assert_eq!(
                r.buckets.iter().map(Bucket::total).sum::<u64>(),
                17,
                "{g:?}"
            );
            assert_eq!(rel.before_tracking + rel.since_tracking, rel.total);
        }
        let m = run(&snaps, t0, Grain::Month, false, 0);
        let starts: Vec<_> = m.buckets.iter().map(|b| b.start.as_str()).collect();
        assert_eq!(starts, ["2026-11-01", "2026-12-01"]);
        assert_eq!(m.buckets[0].by_platform, [5, 0, 0, 0]);
        assert_eq!(m.buckets[1].by_platform, [10, 2, 0, 0]);
        // 2026-11-30 is a Monday: that step and the 12-01 step share a week; 12-07 is the next.
        let w = run(&snaps, t0, Grain::Week, false, 0);
        let starts: Vec<_> = w.buckets.iter().map(|b| b.start.as_str()).collect();
        assert_eq!(starts, ["2026-11-30", "2026-12-07"]);
        assert_eq!(w.buckets[0].total(), 14);
        // 7 and 30 day windows end at the last poll.
        let r = run(&snaps, t0, Grain::Day, false, at(2026, 12, 7, 4));
        assert_eq!((r.releases[0].last_7d, r.releases[0].last_30d), (12, 17));
        let r = run(&snaps, t0, Grain::Day, false, at(2026, 12, 8, 4));
        assert_eq!(r.releases[0].last_7d, 5);
    }

    #[test]
    fn an_asset_first_seen_later_is_wholly_tracked() {
        let t0 = at(2026, 11, 29, 12);
        let snaps = [
            snap(1, "a.pkg", 10, "v1.0.0", 100, t0),
            snap(9, "b.pkg", 11, "v1.1.0", 6, at(2026, 12, 3, 1)),
            snap(9, "b.pkg", 11, "v1.1.0", 9, at(2026, 12, 4, 1)),
        ];
        let r = run(&snaps, t0, Grain::Day, false, at(2026, 12, 5, 0));
        let new = r.releases.iter().find(|x| x.tag == "v1.1.0").unwrap();
        assert_eq!(
            (new.before_tracking, new.since_tracking, new.total),
            (0, 9, 9)
        );
        assert_eq!(r.before_tracking, 100);
        assert_eq!(r.buckets.iter().map(Bucket::total).sum::<u64>(), 9);
    }

    #[test]
    fn a_falling_count_is_never_a_negative_bucket() {
        let t0 = at(2026, 11, 29, 12);
        let snaps = [
            snap(1, "a.pkg", 10, "v1.0.0", 10, t0),
            snap(1, "a.pkg", 10, "v1.0.0", 8, at(2026, 11, 30, 0)),
            snap(1, "a.pkg", 10, "v1.0.0", 12, at(2026, 12, 1, 0)),
        ];
        let r = run(&snaps, t0, Grain::Day, false, at(2026, 12, 2, 0));
        let rel = &r.releases[0];
        assert_eq!(rel.lowered, 1);
        assert_eq!((rel.since_tracking, rel.corrections), (4, -2));
        assert_eq!(
            rel.before_tracking as i64 + rel.since_tracking as i64 + rel.corrections,
            rel.total as i64
        );
        assert_eq!(r.buckets.iter().map(Bucket::total).sum::<u64>(), 4);
        assert_eq!(r.notes.len(), 1);
    }

    #[test]
    fn other_releases_hide_unless_asked_and_platforms_follow_the_names() {
        let t0 = at(2026, 11, 29, 12);
        let snaps = [
            snap(1, "a.pkg", 10, "v1.0.0", 5, t0),
            snap(2, "a.exe", 10, "v1.0.0", 3, t0),
            snap(3, "data.bin", 12, "test-data", 70, t0),
        ];
        let r = run(&snaps, t0, Grain::Day, false, t0);
        assert_eq!(r.releases.len(), 1);
        assert_eq!(r.platforms, [5, 3, 0, 0]);
        let r = run(&snaps, t0, Grain::Day, true, t0);
        assert_eq!(r.releases.len(), 2);
        assert_eq!(r.platforms, [5, 3, 0, 70]);
    }

    #[test]
    fn buckets_start_on_utc_days_mondays_and_first_of_month() {
        let ms = at(2026, 12, 6, 23); // a Sunday
        assert_eq!(bucket_start(ms, Grain::Day, 0), "2026-12-06");
        assert_eq!(bucket_start(ms, Grain::Week, 0), "2026-11-30");
        assert_eq!(bucket_start(ms, Grain::Month, 0), "2026-12-01");
        assert_eq!(bucket_start(0, Grain::Week, 0), "1969-12-29");
    }

    fn day(start: &str, n: u64) -> Bucket {
        Bucket {
            start: start.into(),
            by_platform: [n, 0, 0, 0],
        }
    }

    #[test]
    fn daily_30_runs_oldest_first_and_ends_today() {
        // 2026-12-02 12:00 UTC.
        let as_of = 20_789 * DAY_MS + 12 * 3_600_000;
        let v = daily_30(&[day("2026-12-02", 4), day("2026-11-03", 2)], as_of, 0);
        assert_eq!(v.len(), 30);
        assert_eq!(v[29], 4);
        assert_eq!(v[0], 2);
        assert_eq!(v.iter().sum::<u32>(), 6);
        assert_eq!(date_of(daily_30_since(as_of, 0), 0), "2026-11-03");
    }

    #[test]
    fn a_download_at_local_2330_and_one_at_0030_fall_in_different_days() {
        // Local zone UTC-8: 23:30 on 2026-12-01 local is 07:30 UTC on 12-02; 00:30 local on
        // 12-02 is 08:30 UTC. Both are on 12-02 in UTC, but two days locally.
        let tz = -480;
        let a = 20_789 * DAY_MS + 7 * 3_600_000 + 30 * 60_000;
        let b = 20_789 * DAY_MS + 8 * 3_600_000 + 30 * 60_000;
        assert_eq!(
            bucket_start(a, Grain::Day, 0),
            bucket_start(b, Grain::Day, 0)
        );
        assert_eq!(bucket_start(a, Grain::Day, tz), "2026-12-01");
        assert_eq!(bucket_start(b, Grain::Day, tz), "2026-12-02");
        assert_eq!(date_of(daily_30_since(b, tz), tz), "2026-11-03");
        // 08:30 UTC is local midnight + 30 min: the local day's first ms is 08:00 UTC.
        assert_eq!(daily_30_since(b, tz) % DAY_MS, 8 * 3_600_000);
    }

    #[test]
    fn period_totals_are_utc_calendar_periods() {
        // 2026-12-02 is a Wednesday; the week began Monday 2026-11-30.
        let as_of = 20_789 * DAY_MS + 1;
        let b = [
            day("2026-12-02", 1),
            day("2026-12-01", 2),
            day("2026-11-30", 4),
            day("2026-11-29", 8),
            day("2026-10-31", 16),
        ];
        assert_eq!(period_totals(&b, as_of, 0), (1, 7, 3));
        assert_eq!(period_totals(&[], as_of, 0), (0, 0, 0));
    }

    #[test]
    fn hidden_other_counts_each_release_once() {
        let snap = |id: u64, tag: &str, asset: u64| Snap {
            repo: "o/r".into(),
            release_id: id,
            tag: tag.into(),
            published_at: 0,
            asset_id: asset,
            asset_name: "a".into(),
            count: 1,
            seen_at: 1,
        };
        let s = [
            snap(1, "v1.0.0", 1),
            snap(2, "test-data", 2),
            snap(2, "test-data", 3),
        ];
        let cl = |t: &str| Classified {
            class: classify_tag(None, t),
            overrides: vec![],
        };
        assert_eq!(hidden_other(&s, &cl), 1);
    }
}
