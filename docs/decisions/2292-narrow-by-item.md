# 2292: a changed item outside the functions picks tests by name

Status: accepted, switch off pending a replay. Task #2355, stage s2517.

## Decision

A change outside function bodies that comes to named items (struct, enum, union, const, static,
type alias) picks the tests whose covered functions name the item, rather than every test that ran
any function of the file. Anything the splitter cannot name, or that can change behaviour without
the name (impl headers, traits, macros, serde-like derives, other attributes, tuple structs),
keeps the file-wide pick and says why.

## Why this does not weaken the gate

It narrows selection only where the text shows no function that could reach the item: a function
that does not contain the item's name (or a changed field/variant name, or an enclosing block
header naming it) cannot compile against it. It is off by default (`MASON_NARROW_BY_ITEM=1`) and
applies only to task checks, not the landing batch, which still picks file-wide. Replay miss
counts before/after: **not measured** (see docs/stages/s2517.md); the default must not turn on
until they are.
