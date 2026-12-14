// SPDX-License-Identifier: GPL-3.0-or-later

//! An effort the provider refused and the adapter replaced (task 2793): kept per account so
//! one alert names the configured effort until the owner fixes the mapping. The step itself
//! is not failed for it.

use std::collections::BTreeMap;
use std::sync::Mutex;

static REFUSED: Mutex<BTreeMap<String, (String, String)>> = Mutex::new(BTreeMap::new());

/// Note that `account` was refused `asked` and ran at `used`.
pub fn note(account: &str, asked: &str, used: &str) {
    REFUSED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(account.to_string(), (asked.to_string(), used.to_string()));
}

/// The alerts that are true now: `(key, kind, text)`, one per account.
pub fn alerts() -> Vec<(String, String, String)> {
    REFUSED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(a, (asked, used))| {
            (
                format!("effort-refused:{a}"),
                "provider_warning".to_string(),
                format!(
                    "{a}: the provider refused the configured effort '{asked}'; sessions run at '{used}' instead. Change the tier mapping (providers/<name>.toml) to an effort it accepts"
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_effort_gives_one_alert_naming_it() {
        note("acct-effort-test", "minimal", "low");
        note("acct-effort-test", "minimal", "low");
        let a: Vec<_> = alerts()
            .into_iter()
            .filter(|(k, _, _)| k == "effort-refused:acct-effort-test")
            .collect();
        assert_eq!(a.len(), 1);
        assert!(a[0].2.contains("'minimal'") && a[0].2.contains("'low'"));
    }
}
