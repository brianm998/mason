<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3702: A run `favor-local` sent to GitHub may come back

## Decision

- A run no runner has picked up comes back to this machine after `spill_after`, with room here,
  under `favor-local` as under `favor-remote`.
- Under `favor-local` the project's default `runs_on` says where a run goes once this machine is
  full, not what the run needs, so a Linux default does not keep it off a Mac.
- A `github_only` suite, and a suite whose own `runs_on` names a Windows or Linux runner this
  machine cannot stand in for, never comes back.

## Why

The run was sent away only because this machine was busy. Waiting out `pickup_timeout` (hours)
with the machine idle helps nothing. Placement already reads the default label this way.
