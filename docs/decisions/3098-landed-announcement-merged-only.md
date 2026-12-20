# 3098: only a merged task is announced as landed

Decision: the spoken "has landed" announcement, and the summary that counts it, take a task only
when its state is `Landed` and its outcome is `LandedOutcome::Merged`. A task closed with no change
(`ClosedNoChange`) and a canceled task, including one that landed, was reopened and then canceled,
make no sound and no speech. No new announcement is added for either.

Why: `E::ClosedNoChange` sets `state = Landed` with a `ClosedNoChange` outcome, so the old filter
(`landed.is_some() || state == Landed`) spoke "has landed" for tasks that changed nothing, which the
owner heard as dropped work being announced as landed. Filtering on the state as well as the
outcome keeps a reopened-then-canceled task (whose `landed` is still set) silent.
