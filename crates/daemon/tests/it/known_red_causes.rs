// SPDX-License-Identifier: GPL-3.0-or-later

//! The known-red ceiling counts causes, not tests (#3171): tests sharing a fix task are one
//! cause, tests without one count by their first-error signature.

use crate::support;
use mason_daemon::views::Ctx;
use support::lw::*;

const TOML: &str = "window = \"2s\"\nmax_size = 3\nknown_red_max = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn world_with(entries: &[(String, String, Option<u64>)]) -> W {
    let w = world_rerun(TOML, &[]);
    let t = now();
    for (test, error, fix) in entries {
        w.d.store
            .ledger_seen_red_with(
                "integration",
                test,
                "base",
                "0123456789abcdef",
                t,
                error,
                "scratch",
                t + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
        if let Some(f) = fix {
            w.d.store.ledger_set_fix("integration", test, *f).unwrap();
        }
    }
    w
}

fn tally(w: &W) -> (usize, usize) {
    let world = w.d.world().unwrap();
    mason_daemon::attention::known_red_tally(&w.d, &world, now())
        .get("scratch")
        .copied()
        .unwrap_or((0, 0))
}

#[test]
fn thirty_six_tests_with_one_fix_task_count_as_one_cause() {
    let entries: Vec<_> = (0..36)
        .map(|i| (format!("t_{i}"), format!("error {i}"), Some(9999)))
        .collect();
    let w = world_with(&entries);
    assert_eq!(tally(&w), (1, 36));
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    assert!(w.d.store.freezes().unwrap().is_empty());
}

#[test]
fn tests_without_a_fix_task_count_by_first_error_signature() {
    let mut entries: Vec<_> = (0..5)
        .map(|i| (format!("a_{i}"), "same failure".to_string(), None))
        .collect();
    entries.push(("b_0".into(), "another failure".into(), None));
    entries.push(("c_0".into(), "a third failure".into(), None));
    let w = world_with(&entries);
    assert_eq!(tally(&w), (3, 7));
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    assert_eq!(w.d.store.freezes().unwrap().len(), 1);
}

#[test]
fn the_freeze_reason_names_causes_and_tests() {
    let mut entries: Vec<_> = (0..4)
        .map(|i| (format!("a_{i}"), format!("e{i}"), Some(9999)))
        .collect();
    for (i, e) in ["x", "y"].iter().enumerate() {
        entries.push((format!("u_{i}"), e.to_string(), None));
    }
    entries.push(("u_2".into(), "z".into(), None));
    let w = world_with(&entries);
    let world = w.d.world().unwrap();
    let header = Ctx::new(&w.d, &world).header("");
    assert_eq!(header.known_red, 4);
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    let freezes = w.d.store.freezes().unwrap();
    assert_eq!(freezes.len(), 1, "{freezes:?}");
    assert!(
        freezes[0]
            .reason
            .contains("4 known-red causes (7 tests) exceed known_red_max = 2"),
        "{}",
        freezes[0].reason
    );
    let header = Ctx::new(&w.d, &world).header("");
    assert!(
        header
            .banners
            .iter()
            .any(|b| b.kind == "known_red_ceiling" && b.text.contains("known-red causes (")),
        "{:?}",
        header.banners
    );
}
