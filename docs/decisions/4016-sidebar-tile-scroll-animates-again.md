# 4016: a count tile's scroll animates again (#3780)

Status: accepted (stage s4265). Replaces 1842.

Decision: a tile click scrolls to its section with `motion.run(motion.normal)`.

- The panel appearing with the target already set (it was hidden) jumps.
- If the click also opened a section, the scroll waits `motionNormal` for the unfold, then runs. A
  later click drops a waiting scroll.

Why it is safe now: 1842 removed the animation because an animated scroll does not advance in the
unattended test windows. Motion is now off unless an app's window root calls `.motionEnabled()`, so a
hosted test view has no animation and no wait, and scrolls as under 1842.

Trade-off: with motion on, a tile that opens a section scrolls one `motionNormal` later.
