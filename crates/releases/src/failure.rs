// SPDX-License-Identifier: GPL-3.0-or-later

//! What kind of failure a red build is, what to tell the owner, and what the release-fix loop
//! does next (task 1705, decision 1825). Pure: the daemon gathers the facts (which step
//! failed, why, what the fix task is doing) and does what these functions say.
//!
//! A failure spends a build number, never a version: the outcomes keep their names
//! `failed-before-upload` and `failed-after-upload`.

use crate::config::FixConfig;
use crate::release_run::Ended;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureClass {
    /// A gate (or the version rules) refused to start the build.
    GateRefused,
    /// The build itself, or the bump and tag before it, went red.
    BuildRed,
    Signing,
    Upload,
    /// The store did not finish processing the build in time.
    StoreTimeout,
    /// The run was not seen to end, or a destination could not be confirmed.
    Unconfirmed,
    Cancelled,
}

impl FailureClass {
    pub const ALL: [FailureClass; 7] = [
        FailureClass::GateRefused,
        FailureClass::BuildRed,
        FailureClass::Signing,
        FailureClass::Upload,
        FailureClass::StoreTimeout,
        FailureClass::Unconfirmed,
        FailureClass::Cancelled,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FailureClass::GateRefused => "gate-refused",
            FailureClass::BuildRed => "build-red",
            FailureClass::Signing => "signing",
            FailureClass::Upload => "upload",
            FailureClass::StoreTimeout => "store-timeout",
            FailureClass::Unconfirmed => "unconfirmed",
            FailureClass::Cancelled => "cancelled",
        }
    }

    /// One sentence for the owner: what happened and who must act.
    pub fn sentence(self) -> &'static str {
        match self {
            FailureClass::GateRefused => {
                "The release gate refused to start this build, so nothing was built; fix what the gate names, then build again."
            }
            FailureClass::BuildRed => {
                "The build failed before anything was uploaded; the project's own code or workflow needs a fix, then a new build."
            }
            FailureClass::Signing => {
                "Signing failed, which is a certificate or key problem the owner must fix outside the code; then build again."
            }
            FailureClass::Upload => {
                "The build was made but an upload failed; the draft is kept, so check the destination, then retry or discard it."
            }
            FailureClass::StoreTimeout => {
                "The store did not finish processing the build in time; look at the store before anything else, as it may still arrive."
            }
            FailureClass::Unconfirmed => {
                "MASON could not confirm how this build ended; look at the run and the destinations before building again."
            }
            FailureClass::Cancelled => {
                "This build was cancelled; build again when you want it."
            }
        }
    }

    /// What is safe to do next. Never empty. None of them makes a build public.
    pub fn actions(self) -> &'static [&'static str] {
        match self {
            FailureClass::GateRefused => &["fix what the gate names", "build again"],
            FailureClass::BuildRed => &["fix the code", "build again (same version)", "discard"],
            FailureClass::Signing => &["fix the signing secret or certificate", "build again"],
            FailureClass::Upload => &["check the destination", "retry the failed jobs", "discard"],
            FailureClass::StoreTimeout => {
                &["check the store", "wait", "build again (next build number)"]
            }
            FailureClass::Unconfirmed => &["look at the run", "retry", "discard"],
            FailureClass::Cancelled => &["build again", "discard"],
        }
    }

    /// Only a failure in the project's own code or gate is one a fix task can mend.
    pub fn fixable(self) -> bool {
        matches!(self, FailureClass::GateRefused | FailureClass::BuildRed)
    }
}

fn mentions(reason: &str, words: &[&str]) -> bool {
    let r = reason.to_lowercase();
    words.iter().any(|w| r.contains(w))
}

/// `Missing ... secrets: NAME ...`, as a workflow says which of its secrets are not set. The
/// names may be redacted, so they are not looked at.
fn names_a_missing_secret(reason: &str) -> bool {
    let r = reason.to_lowercase();
    r.find("missing ").is_some_and(|i| {
        let rest = &r[i..];
        rest.contains(" secrets:") || rest.contains(" secret:")
    })
}

/// The class of an ended build, or `None` for a ready one. `failing_step` is the step that
/// failed (when one did) and `reason` the text it failed with.
///
/// Signing and store timeouts have no field of their own in what providers observe yet, so
/// they are told apart by the reason text.
pub fn classify(ended: Ended, failing_step: Option<&str>, reason: &str) -> Option<FailureClass> {
    let signing = mentions(
        reason,
        &[
            "signing",
            "codesign",
            "certificate",
            "provisioning",
            "keystore",
        ],
    ) || names_a_missing_secret(reason);
    Some(match ended {
        Ended::Ready => return None,
        Ended::Cancelled { .. } => FailureClass::Cancelled,
        Ended::Unconfirmed => {
            if mentions(reason, &["store"])
                && mentions(reason, &["timed out", "timeout", "processing"])
            {
                FailureClass::StoreTimeout
            } else {
                FailureClass::Unconfirmed
            }
        }
        Ended::FailedBeforeUpload => match failing_step {
            Some("releasable" | "gate" | "version") => FailureClass::GateRefused,
            _ if signing => FailureClass::Signing,
            _ => FailureClass::BuildRed,
        },
        Ended::FailedAfterUpload => {
            if signing {
                FailureClass::Signing
            } else {
                FailureClass::Upload
            }
        }
    })
}

/// How the fix task of a failed build stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixTask {
    None,
    /// Filed and not landed yet.
    Open,
    Landed,
    /// Canceled: it will never land.
    Dead,
}

/// What the release-fix loop does next for one failed build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixStep {
    /// Nothing: the loop is off, or the failure is not one a fix task can mend.
    Idle,
    FileTask,
    /// A task is open; wait.
    Wait,
    /// The task landed: check the gate and start one new build.
    Rebuild,
    /// The loop stops and the owner is told: the cap is reached or the task died.
    Stop,
}

/// `attempts` is how many fix builds this failure chain already used; `rebuilt` that this
/// very build already has its fix build.
pub fn fix_next(
    cfg: &FixConfig,
    class: FailureClass,
    attempts: u32,
    task: FixTask,
    rebuilt: bool,
) -> FixStep {
    if !cfg.enabled || !class.fixable() || rebuilt {
        return FixStep::Idle;
    }
    if attempts >= cfg.attempts.min(FixConfig::MAX_ATTEMPTS) {
        return FixStep::Stop;
    }
    match task {
        FixTask::None => FixStep::FileTask,
        FixTask::Open => FixStep::Wait,
        FixTask::Landed => FixStep::Rebuild,
        FixTask::Dead => FixStep::Stop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(attempts: u32) -> FixConfig {
        FixConfig {
            enabled: true,
            attempts,
        }
    }

    #[test]
    fn each_class_has_a_sentence_and_actions() {
        let mut names = std::collections::HashSet::new();
        for c in FailureClass::ALL {
            assert!(c.sentence().ends_with('.'), "{c:?}");
            assert!(!c.actions().is_empty(), "{c:?}");
            assert!(names.insert(c.name()));
        }
        assert_eq!(names.len(), 7);
    }

    #[test]
    fn gate_refused() {
        for step in ["releasable", "gate", "version"] {
            assert_eq!(
                classify(Ended::FailedBeforeUpload, Some(step), "base is red"),
                Some(FailureClass::GateRefused)
            );
        }
    }

    #[test]
    fn build_red() {
        assert_eq!(
            classify(
                Ended::FailedBeforeUpload,
                Some("build"),
                "the build run ended Failed"
            ),
            Some(FailureClass::BuildRed)
        );
        assert_eq!(
            classify(Ended::FailedBeforeUpload, None, ""),
            Some(FailureClass::BuildRed)
        );
    }

    #[test]
    fn signing() {
        assert_eq!(
            classify(Ended::FailedBeforeUpload, Some("build"), "codesign failed"),
            Some(FailureClass::Signing)
        );
        assert_eq!(
            classify(
                Ended::FailedAfterUpload,
                Some("destinations"),
                "Certificate expired"
            ),
            Some(FailureClass::Signing)
        );
    }

    #[test]
    fn a_missing_signing_secret_is_signing_and_a_compile_error_is_not() {
        let class = |error: &str| {
            let reason = format!(
                "the build run ended Failed: macOS App Store: failed at step \"Archive\": {error}"
            );
            classify(Ended::FailedBeforeUpload, Some("build"), &reason)
        };
        for error in [
            "Missing macOS App Store secrets: [secret] MAC_INSTALLER_DIST_CERTIFICATE_PASSWORD",
            "Missing macOS App Store secrets: [secret]",
        ] {
            assert_eq!(class(error), Some(FailureClass::Signing), "{error}");
        }
        for error in [
            "cannot find 'secretStore' in scope",
            "missing argument label 'secrets:' in call",
        ] {
            assert_eq!(class(error), Some(FailureClass::BuildRed), "{error}");
        }
    }

    #[test]
    fn upload() {
        assert_eq!(
            classify(
                Ended::FailedAfterUpload,
                Some("destinations"),
                "testflight is Failed"
            ),
            Some(FailureClass::Upload)
        );
    }

    #[test]
    fn store_timeout() {
        assert_eq!(
            classify(
                Ended::Unconfirmed,
                Some("destinations"),
                "the store timed out processing"
            ),
            Some(FailureClass::StoreTimeout)
        );
    }

    #[test]
    fn unconfirmed() {
        assert_eq!(
            classify(
                Ended::Unconfirmed,
                Some("build"),
                "the build was not seen to end in time"
            ),
            Some(FailureClass::Unconfirmed)
        );
    }

    #[test]
    fn cancelled_and_ready() {
        assert_eq!(
            classify(Ended::Cancelled { uploaded: false }, None, ""),
            Some(FailureClass::Cancelled)
        );
        assert_eq!(classify(Ended::Ready, None, ""), None);
    }

    #[test]
    fn only_gate_and_build_reds_are_fixable() {
        let f: Vec<_> = FailureClass::ALL
            .into_iter()
            .filter(|c| c.fixable())
            .collect();
        assert_eq!(f, [FailureClass::GateRefused, FailureClass::BuildRed]);
    }

    #[test]
    fn fix_decisions() {
        let b = FailureClass::BuildRed;
        assert_eq!(
            fix_next(&FixConfig::default(), b, 0, FixTask::None, false),
            FixStep::Idle
        );
        assert_eq!(
            fix_next(&on(2), FailureClass::Upload, 0, FixTask::None, false),
            FixStep::Idle
        );
        assert_eq!(
            fix_next(&on(2), b, 0, FixTask::None, false),
            FixStep::FileTask
        );
        assert_eq!(fix_next(&on(2), b, 0, FixTask::Open, false), FixStep::Wait);
        assert_eq!(
            fix_next(&on(2), b, 0, FixTask::Landed, false),
            FixStep::Rebuild
        );
        assert_eq!(fix_next(&on(2), b, 0, FixTask::Landed, true), FixStep::Idle);
        assert_eq!(fix_next(&on(2), b, 0, FixTask::Dead, false), FixStep::Stop);
        assert_eq!(fix_next(&on(2), b, 2, FixTask::None, false), FixStep::Stop);
        assert_eq!(fix_next(&on(9), b, 5, FixTask::None, false), FixStep::Stop);
        assert_eq!(
            fix_next(&on(9), b, 4, FixTask::None, false),
            FixStep::FileTask
        );
    }
}
