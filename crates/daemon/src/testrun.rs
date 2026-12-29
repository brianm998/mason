// SPDX-License-Identifier: GPL-3.0-or-later
//! What a test run is told about itself, through its environment, so that the scratch-world
//! slots of one machine are shared per run and a landing batch's run goes first (#4337).

/// The variable that names the run a process belongs to.
pub const RUN_ENV: &str = "MASON_TEST_RUN";
/// Set to `1` in a landing batch's run before the landing, and nowhere else.
pub const LANDING_ENV: &str = "MASON_TEST_LANDING";

/// `env` naming the run `run`, unless it names one already.
pub(crate) fn named(mut env: Vec<(String, String)>, run: &str) -> Vec<(String, String)> {
    if !env.iter().any(|(k, _)| k == RUN_ENV) {
        env.push((RUN_ENV.to_string(), run.to_string()));
    }
    // Override any landing flag inherited by a daemon started inside a test.
    if !env.iter().any(|(k, _)| k == LANDING_ENV) {
        env.push((LANDING_ENV.to_string(), "0".to_string()));
    }
    env
}

/// What the suites of a landing batch's run `id_prefix` start with. Before the landing
/// (`landing`) they are one run for the whole batch, marked as a landing's; any other run of a
/// batch (post-land, a revert check) shares its own prefix across suites.
pub(crate) fn batch_env(landing: bool, project: &str, id_prefix: &str) -> Vec<(String, String)> {
    if !landing {
        return named(vec![], &format!("{project}-{id_prefix}"));
    }
    let run = crate::batch_home::batch_of(id_prefix)
        .map_or_else(|| id_prefix.to_string(), |b| format!("{project}-b{b}"));
    named(vec![(LANDING_ENV.to_string(), "1".to_string())], &run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batchs_run_before_landing_is_marked_as_landing_and_its_post_land_run_is_not() {
        let get = |env: &[(String, String)], name: &str| {
            env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
        };
        let before = named(batch_env(true, "p", "b12-r1"), "b12-r1-suite");
        assert_eq!(get(&before, LANDING_ENV).as_deref(), Some("1"));
        assert_eq!(get(&before, RUN_ENV).as_deref(), Some("p-b12"));
        // Every round and rerun of the batch is the same run.
        assert_eq!(
            get(&batch_env(true, "p", "b12-r2base1-0"), RUN_ENV),
            get(&before, RUN_ENV)
        );
        let after = named(batch_env(false, "p", "b12-post"), "b12-post-suite");
        assert_eq!(get(&after, LANDING_ENV).as_deref(), Some("0"));
        assert_eq!(get(&after, RUN_ENV).as_deref(), Some("p-b12-post"));
    }
}
