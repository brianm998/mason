<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2908: A project accepts every configured adapter by default

Status: accepted (task 3111).

## Decision

A project file with no `agents`, `provider` or `account` runs on every adapter that has an
account in `providers.toml`, preferred first in the owner's account order (`accounts` still
narrows the pool). The first adapter is kept as `provider = "x"` keeps it; a later one that runs
without MASON's command guard hook is left out of the default unless `agents_ack` accepts it
(`<adapter>-without-guard-hook`), and `mason project show` says which and why. With no accounts
known (no daemon config) the default stays Claude alone.

A project locked to one adapter (`agents` of one, `provider`) or one account (`account`) keeps
that meaning. `mason doctor`, `mason project show` and `mason project reload` print
"<project> only runs on <x>; a task waiting at its limit cannot move (`agents`/`account` in
<file>)". `mason project show` and `mason doctor` list the effective adapters and whether the
list is the default or the owner's.

## Why a lock is a warning, not a refusal

A lock is sometimes right: a trial of one provider, an account with a budget, a project that
needs one model. Refusing it would take the choice away; the failure was an invisible lock that
left tasks waiting 30 hours behind one provider's limit. A warning makes the lock visible and
deliberate without blocking the owner.

## Not changed

No config key is added, so `docs/config/census*` does not change. Existing files with explicit
keys keep their meaning. Not verified: behaviour against a live daemon.
