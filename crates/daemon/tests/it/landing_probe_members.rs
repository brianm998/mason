// SPDX-License-Identifier: GPL-3.0-or-later

//! A red batch of four is searched by probing each member but the last alone, all at once:
//! one probe round finds the culprit. No timing assertions.

use mason_landing::plan::{pin_early_probed, Pin};

#[test]
fn a_red_batch_of_four_finds_its_culprit_in_one_probe_round() {
    let ids = [11u64, 12, 13, 14];
    for bad in ids {
        let mut rounds = 0;
        let mut sets_seen = 0;
        let is_red = |s: &[u64]| s.contains(&bad);
        let r = pin_early_probed(
            &ids,
            None,
            &mut |s| is_red(s),
            Some(&mut |sets: &[Vec<u64>]| {
                rounds += 1;
                sets_seen += sets.len();
                sets.iter().map(|s| is_red(s)).collect()
            }),
            None,
            &mut |_| {},
            true,
            &mut |_, _| false,
        );
        assert_eq!(r, Pin::Groups(vec![vec![bad]]));
        assert_eq!(rounds, 1, "culprit {bad}");
        assert_eq!(sets_seen, 3);
    }
}
