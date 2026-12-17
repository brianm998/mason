# 2824: Landing step strip is one shared model

Decision: the strip's rules (collapse a re-entered step to one chip with a round badge, stuck
step from `stuck_step` or else the current one, stuck reason first, "~" for approximate counts)
live in `MonitorCore`, so the Mac, iPad and iPhone draw the same thing and the Compose task can
copy it. The feature key is `landing-step-strip`, since `landing-batch-steps` is taken.
Old daemons without `steps` keep the per-phase line.
