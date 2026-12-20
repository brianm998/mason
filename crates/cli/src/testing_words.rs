// SPDX-License-Identifier: GPL-3.0-or-later

//! The help text of `mason task add` names the testing levels (#3302).

#[cfg(test)]
mod tests {
    #[test]
    fn task_add_help_lists_the_testing_words() {
        for w in [
            "--testing none|smoke|medium|full",
            "--testing-override",
            "mason task testing",
        ] {
            assert!(crate::HELP.contains(w), "{w}");
        }
    }
}
