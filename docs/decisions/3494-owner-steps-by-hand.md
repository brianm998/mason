# 3494: a manual owner step is text with a chat; `run` must be shell (task 3785)

## Problem
A card offered prose as a copyable command, because every tool but `submit_diagnosis` refused an
empty `run`, so an agent with a manual step had to put its sentence there.

## Decision
- Every tool that takes owner steps accepts a step with `run` empty or absent when `why` and
  `expect` are given. `dir` is not required of such a step on a node.
- A non-empty `run` must be shell. Two checks, neither enough alone:
  - `card::prose_run` judges the first command word: a capitalised English word, a list bullet, an
    all-capitals heading, or `please`/`you`/`ensure`. It compares case-sensitively and never asks
    this machine which commands exist. `R`, `Rscript` and the X servers are the listed exceptions.
  - The daemon parses the text with `/bin/bash -n` and an empty environment. Nothing is executed.
- A card that has to be rebuilt or was rewritten carries a failing `run` as a manual step, with the
  text moved to `why`.
- Both monitors draw a manual step as text, with no code box or copy control, and a prominent
  button that opens the steps chat naming the step.

This changes the step contract's validation (`contract.rs`, protected): an empty `run` is now
accepted, and prose or unparseable text is now refused.

## Limits
- Lower-case prose that begins with a real command name (`install a JDK ...`) and parses passes.
- A capitalised command not in the list is refused unless given by path.
- The coordinator's bash is 3.2: bash 4 syntax (`;&`, `|&`, `&>>`) is refused even for a node step,
  and a `case` inside `$( )` may be too. Zsh-only syntax is not required to pass.
