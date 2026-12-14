# 2384: Say how the command ended when its results file is missing

Status: accepted (owner approval needed for the suites.rs part).

A killed runner or a step timeout looked the same as a crash in the suite. The facts were already
in `result.json`, so no workflow changes: they are carried to the judgment and quoted in the
note. The verdict and the note's leading text are unchanged so existing matching keeps working.
