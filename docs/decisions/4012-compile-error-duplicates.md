# 4012: a quoted compile error makes an agent's filing a duplicate

## Context

One Linux compile error in star became four tasks (#3906/#3907 from the CI watch, #3920 and #3921 from agents). `similar` needs titles that share 40% of their words, so differently worded titles over one error never compared bodies.

## Decision

An agent's filing whose body or evidence quotes a compiler error (file name and message) that the body of a live task of the target project also quotes is refused as `duplicate of #N`, the lowest such N. This holds for a filing that blocks its task too, so its agent can name #N as what it waits for.

- The file is compared by name only, without folders, line or column: runners, worktrees and later commits change them.
- The message loses its quotes, the advice after `; ` and any further sentence on the same line.
- A message of fewer than four words counts for nothing.
- Only agents' filings (`proposals::file`). The owner's and health filings are unchanged, and landed or closed tasks are not matched by error: a later break may quote the same words.

## Trade-off

Two files of the same name with the same message in one project are taken for one defect. The answer names the task, and the cost of a wrong match is one refused filing.
