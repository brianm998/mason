# 2733: the lint suite prints step markers; the display reads them

Status: accepted.

The lint suite's command prints `lint step K of 7: <name>` before each check and runs clippy with cargo's progress lines on. The daemon reads the last marker and the last `Building … N/M` line from the run's own output and shows them as the activity. The verdict is unchanged (`pass_regex`, `fail_regex`), and a test checks that no marker or progress line matches either. The step bar draws (K-1 + crates done/total)/N, so a step is counted done once the next one starts.
