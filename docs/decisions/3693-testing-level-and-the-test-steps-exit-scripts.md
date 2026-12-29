# 3693: the test step's exit scripts depend on the testing level

Status: accepted (task 3872). It records what the code and decisions 1762 and 3116 already do together; no behaviour changes. Amended by
4060: a filed `full` no longer runs the wide pick in the test step.

## Question

Task 3751's test step ran 619 of 902 exit scripts, picked by the coverage map, while the comment on `[suite.exit-scripts]` in `.mason/mason.toml` said a test step runs only the task's own and red scripts. Which is right?

## Decision

The code. #3751 was filed at testing level `full`, which asks for the wide run at the test step (decision 3116, `docs/testing-levels.md`). Decision 1762's short list is the rule for `medium` and for a task with no filed level. The comment was incomplete and is corrected.
