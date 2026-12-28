# 4123: a known red with a live fix does not hold the project (#4343)

## Rule

A red does not hold the project when every red name is a test or exit script with a base-red
ledger entry that records how it failed and names a live fix (`redlane::is_live_fix`). One
function, `redlane::known_reds_fixes`, decides it for the post-land hold and for the red pause.

It holds, as before, when there is no name, a build is red (no test name, or the ledger's
`build`), a suite of the `lint` tier is red, an entry records no error, or a name has no live
fix (failed, canceled, paused, waiting for the owner, or landed and still red).

For the red pause, the names are those the ledger lists for each live fix. A live fix with no
entry pauses as before.

## What follows

- The hold row stays stored with its names, so it applies again by itself when the fix stops
  being live.
- Under such a hold a task may still land alone, unless it may run a held name: an exit script
  the coverage map picks for its change, or a test of a suite its change impacts. For the cargo
  suite the covered tests of its files decide; for any other impacted suite, and whenever the
  pick is not known, the task takes the batch path.
- A post-land run red only in such names, each failing as recorded, puts no new hold, files no
  task and reverts nothing.
- A name with a recorded error that fails another way is a new red. The hold then also gets the
  suite without a test name, which holds whatever the ledger says, and lifts when the suite is
  seen to have run on a green tree. Keeping the error in the hold itself would have needed a
  store migration.

## Trade-off

This loosens when new work starts and when a task may land alone. It loosens no test verdict: a
known red is still red.
