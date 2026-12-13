# 2227: a landing round continues a suite that only ran out of time

Decision: in a landing round, a suite whose failing entries are all `not run: out of time` lines is unfinished, not red. It is run again for the scripts that did not run, and is red only for scripts that ran and failed. Round 1 of batch #1443 counted 540 such lines as failures and split a batch for nothing. We reuse `exhausted::ran` and weaken no check: a real failure still makes the round red.

Unverified: a run against a real daemon.
