<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4792: One question per project, and answers kept as project facts

The owner was asked the same thing once per task (ten tasks about one missing corpus in five
hours). The owner approved this on 2027-01-01.

## When two questions are the same

In one project: the same non-empty `key`, or the same ask (compared as lower-case words) with
the same option labels, or triage saying so (`same_as`) for a card with the same option labels.
A key matches even when the wording and options differ, so a key has to name its subject.

Never shared and never remembered: `weakening` (a waiver is per diff), the review-cap and task
budget cards, a re-asked card, an explorer's close, and a card that offers to start a workflow.
Failure cards are left to the cause cards.

The joined task raises no alert, gets no triage session and no window expiry. The one answer is
given to each task as itself, with its own card's hash, by the same answerer; options are matched
by label. A join holds only while both cards are unchanged.

## What is remembered

At most one fact per owner answer, replacing the project's fact about the same question. Stored
without asking when the answer (or a context of at most 200 characters) holds a path, a URL, a
tool version (`Xcode 27.3`) or says something is not there (`has no`, `there is no`,
`is not installed`). Otherwise only with `remember` (`mason task answer --remember`, or
`"remember": true` on the answer request). This rule is words, not a model's judgement.
Answers by triage, the clock or another fact are not remembered.

## Answering from a fact

Held to what triage's answer is held to: nothing `triageguard` refuses (skipping tests, landing
now, gates, budgets, trust, releases, credentials, protected paths), whether in the question or
the answer. A refused question is also never remembered. A fact applies to the same key or the
same ask, with no options or an option it names; triage may apply another one by number. It
answers a task once per question, so an agent that asks again reaches the owner.

Prompts carry a project's 20 newest facts (explore and develop).

## The weakening waiver

A gate replaced the waiver's hold with an unapproved one whenever the head or diff moved. It now
moves the approval on when every weakening finding is covered (#2794) **and** the changed
protected hunks are those of the commit the waiver was given for. A further protected change
still asks: the owner has not seen it.
