# 1337: the file hold is not widened

Decision: no wider file hold (Developing tasks, a hot-file list, or both) is built. A replay of
the 143 mason merge-conflict send-backs of the last 14 days (docs/stages/s1347.md,
scripts/replay_file_hold.py) shows today's rule catches 5, and the widest variant 9 at the
current 2 h cap, for about 806 task-hours of waiting. Raising the cap to 24 h catches 59 at about
10 000 task-hours. No variant reaches half for an acceptable wait, so no proposal is filed.

- Limits: no queue re-simulation; the store gave 7.5 days for the hot list; 42 conflicts could not
  be attributed to another task; the ticket's 165 was not reproduced (143 found).
