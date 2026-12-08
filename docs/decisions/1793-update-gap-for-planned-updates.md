<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1793: planned updates keep a least gap

## Decision

The planner applies `min_gap_s` (default 2 h) after the last takeover to every planned update, urgent ones through `[auto] urgent_min_gap_s` (default `min_gap_s`, 0 goes at once). Inside the gap an update waits until the gap ends or a takeover would interrupt nothing. Manual updates ignore the gap.

## Why

On 2026-12-07 two urgent updates an hour apart each abandoned one to two hours of checks. The gap bounded only follower updates; planned ones skipped it.

## Left open

An urgent fix that must go inside the gap while checks run waits up to the gap; the owner sets `urgent_min_gap_s` lower or updates by hand.
