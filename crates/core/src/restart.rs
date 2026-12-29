// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether a task may be retried or restarted (decision 1447). Restarting a task that is making
//! progress throws away its work and, for a member of a running landing batch, voids the batch's
//! result. Pure: the daemon gathers the [`Facts`], and no `stuck` finding is one of them.

use crate::State;

/// Who asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor {
    /// The owner; `confirmed`: they asked to restart (`--restart`, the monitors' dialog).
    Owner { confirmed: bool },
    /// Everything else: health, recovery, auto-retry, diagnosis, repeat-red, an agent, an
    /// unnamed caller.
    Automated,
}

/// The running landing batch that holds a task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    /// `None`: it has no record yet.
    pub id: Option<u64>,
    /// Its phase, such as `verifying`.
    pub phase: String,
}

/// What is true of the task now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub task: u64,
    pub state: State,
    /// The running batch that holds it and still owes it a verdict.
    pub batch: Option<Batch>,
    pub queued_to_land: bool,
    /// What it waits for (capacity or another task), as words that follow "is waiting".
    pub waiting: Option<String>,
    /// Its test step waits for the owner's approval. Kept beside `waiting` because the owner may
    /// still retry such a task.
    pub approval: bool,
    /// The run that is alive, as words that follow "has a live run:".
    pub live: Option<String>,
    /// How long the step has had no live run and no wait (0: it has, or it is not known).
    pub silent_ms: u64,
    /// The quiet time past which such a step may be retried without `--restart` (0: never).
    pub silent_limit_ms: u64,
}

/// May `actor` retry the task? `Err` names the fact that refuses it.
pub fn judge(actor: Actor, f: &Facts) -> Result<(), String> {
    let t = f.task;
    // A failed task, and one that needs attention, has stopped: it is retried as ever.
    if matches!(f.state, State::Failed | State::NeedsAttention) {
        return Ok(());
    }
    if let Some(b) = f.batch.as_ref().filter(|_| f.state.is_step()) {
        return Err(match b.id {
            Some(id) => format!("#{t} is in batch #{id}, which is {}", b.phase),
            None => format!("#{t} is in a landing batch that is {}", b.phase),
        });
    }
    match actor {
        Actor::Owner { confirmed } => {
            let silent = f.silent_limit_ms > 0
                && f.live.is_none()
                && f.waiting.is_none()
                && f.silent_ms >= f.silent_limit_ms;
            if f.state.is_step() && !confirmed && !silent {
                return Err(format!(
                    "#{t} is not failed (its step is running); restarting it throws away that \
                     work: send \"restart\": true (`--restart`) to restart the step"
                ));
            }
            Ok(())
        }
        Actor::Automated => {
            if f.queued_to_land {
                Err(format!("#{t} is queued to land"))
            } else if f.approval {
                Err(format!(
                    "#{t} is waiting for the owner's approval (`mason task approve-protected {t}` \
                     for a workflow edit); a restart would only wait again"
                ))
            } else if let Some(w) = &f.waiting {
                Err(format!("#{t} is waiting {w}"))
            } else if let Some(l) = &f.live {
                Err(format!("#{t} has a live run: {l}"))
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: Actor = Actor::Owner { confirmed: false };
    const CONFIRMED: Actor = Actor::Owner { confirmed: true };

    fn facts(state: State) -> Facts {
        Facts {
            task: 1391,
            state,
            batch: None,
            queued_to_land: false,
            waiting: None,
            approval: false,
            live: None,
            silent_ms: 0,
            silent_limit_ms: 0,
        }
    }

    fn in_batch(state: State) -> Facts {
        Facts {
            batch: Some(Batch {
                id: Some(1020),
                phase: "verifying".into(),
            }),
            ..facts(state)
        }
    }

    #[test]
    fn a_step_silent_past_the_limit_is_retried_without_restart() {
        let quiet = Facts {
            silent_ms: 40,
            silent_limit_ms: 30,
            ..facts(State::Testing)
        };
        assert!(judge(OWNER, &quiet).is_ok());
        let young = Facts {
            silent_ms: 10,
            ..quiet.clone()
        };
        assert!(judge(OWNER, &young).is_err());
        let live = Facts {
            live: Some("a run".into()),
            ..quiet
        };
        assert!(judge(OWNER, &live).is_err());
    }

    #[test]
    fn nobody_pulls_a_member_out_of_a_running_batch() {
        for who in [Actor::Automated, OWNER, CONFIRMED] {
            assert_eq!(
                judge(who, &in_batch(State::Landing)),
                Err("#1391 is in batch #1020, which is verifying".into())
            );
        }
    }

    #[test]
    fn a_batch_without_a_record_still_holds_its_member() {
        let mut f = in_batch(State::Landing);
        f.batch = Some(Batch {
            id: None,
            phase: "forming".into(),
        });
        assert_eq!(
            judge(CONFIRMED, &f),
            Err("#1391 is in a landing batch that is forming".into())
        );
    }

    #[test]
    fn a_failed_or_needs_attention_task_is_retried_by_every_actor() {
        for state in [State::Failed, State::NeedsAttention] {
            let mut f = in_batch(state);
            f.queued_to_land = true;
            f.waiting = Some("for a compile slot".into());
            f.live = Some("an open run".into());
            for who in [Actor::Automated, OWNER, CONFIRMED] {
                assert_eq!(judge(who, &f), Ok(()), "{state:?} {who:?}");
            }
        }
    }

    #[test]
    fn automation_is_refused_by_each_sign_of_progress_and_told_which() {
        let queued = Facts {
            queued_to_land: true,
            ..facts(State::Landing)
        };
        let waiting = Facts {
            waiting: Some("for a compile slot".into()),
            ..facts(State::Testing)
        };
        let live = Facts {
            live: Some("an open test step on node marmot".into()),
            ..facts(State::Testing)
        };
        for (f, said) in [
            (queued, "queued to land"),
            (waiting, "waiting for a compile slot"),
            (live, "a live run: an open test step on node marmot"),
        ] {
            let why = judge(Actor::Automated, &f).unwrap_err();
            assert!(why.contains(said) && why.contains("#1391"), "{why}");
            assert_eq!(judge(CONFIRMED, &f), Ok(()), "the owner may: {why}");
        }
    }

    #[test]
    fn a_step_waiting_for_approval_is_restarted_by_the_owner_alone() {
        let f = Facts {
            approval: true,
            ..facts(State::Testing)
        };
        let why = judge(Actor::Automated, &f).unwrap_err();
        assert!(why.contains("approve-protected 1391"), "{why}");
        assert_eq!(judge(CONFIRMED, &f), Ok(()));
    }

    #[test]
    fn a_step_with_no_sign_of_progress_may_be_restarted_by_automation() {
        assert_eq!(
            judge(Actor::Automated, &facts(State::Developing)),
            Ok(()),
            "that is what a restart is for"
        );
    }

    #[test]
    fn the_owner_restarts_a_step_only_with_the_confirmation() {
        let mut f = facts(State::Developing);
        f.live = Some("an agent step".into());
        assert!(judge(OWNER, &f).unwrap_err().contains("--restart"));
        assert_eq!(judge(CONFIRMED, &f), Ok(()));
    }
}
