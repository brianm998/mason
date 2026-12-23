# 3493: Two develop attempts keep what they know on disk

Status: accepted (task #3795). Extends 1410.

## Problem
Two attempts held their state in the job's threads. A daemon restart could start the second
session late or not at all, judge an attempt again, or leave the task's branch moved with nothing
recorded. A step that failed left the second session running, and nothing swept its worktree.

## Decision
- The task's folder holds what was decided: the second worktree's marker (the round is two), each
  attempt's verdict, and the choice, written before the branch is moved.
- The choice, once written, is what a rerun carries out, whatever the settings or the base say.
- A step that is over stops both attempts and discards the second one's worktree. The worktree
  sweep removes what no job was left to remove, uncommitted work included: an attempt that was not
  kept is throwaway. The one kept after a failed promotion stays for the failed task's keep period.
- A second attempt starts only beside the first, also when its slot is granted late. A session
  already running is picked up after a restart even if its account is held by then.
