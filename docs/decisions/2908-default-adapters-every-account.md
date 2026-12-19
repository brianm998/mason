# 2908: Warn about a locked project

Status: accepted (task 3111).

## Decision

The default of every configured adapter landed with task 3150 (`agents_explicit`, `agents_deny`).
A project locked to one adapter (`agents` of one) or one account (`account`) keeps that meaning;
`mason doctor` and `mason project show` print "<project> only runs on <x>; a task waiting at its
limit cannot move (`agents`/`account` in <file>)".

## Why a warning, not a refusal

A lock is sometimes right: a trial of one provider, an account with a budget. Refusing it takes
the choice away; the failure was an invisible lock that left tasks waiting 30 hours behind one
provider's limit. No config key is added.
