# 2959: Split free runner units between waiting tasks

Status: accepted

Decision: a flexible runner grant takes at most its share of the free units while other runner
requests wait (`free / waiting`, or `[order] gha_task_share_pct`), and landing's width counts only
units held below the landing band.
Evidence: on 12-17 a run granted 1 of 8 kept its unit while three runners stood idle for 45 min.
