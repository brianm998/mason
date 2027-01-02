<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4806: A health session never waits for the owner

Of 149 health sessions in nine days, 80 ended after two hours with no answer, and while one waited
its findings were not looked at again. The owner approved this on 2027-01-01.

## Rule

A health session ends with its verdict. A decision it needs is a decision card; otherwise its
finding is in the health log.

## Where the card lives

A card needs a task and a health session has none. As a slowdown card does (task 2270), it hangs on
a proposed task of MASON's own project: monitors, attention, triage and the topic screen then treat
it as any card. The task is not work: answering cancels it. The clock never answers it.

## What an answer does

It is recorded (`answered` health row) and nothing runs. The operational actions a session may
take are still its own `acted`; what is left for the owner is work only the owner does. No option
carries an action triage may take, so triage can only escalate: an automatic pick with no effect
would hide the finding.

## Waits behind live holders

A `stuck:wait` with no recent grant is a note when every holder is alive and has held for less than
its measured time. A holder with no measured time or no known process does not count.
