# 4104. Control red-fix landing priority separately from admission

A project may want to start other work while develop is red and still land the
fix first. Use `red_pause_max_s` for admission and `red_lane_max_s` for landing.
Each defaults to 10800 seconds and counts from the first live fix's admission.
Zero disables only the corresponding behavior.

Projects that previously customized the pause must set the lane limit too if
they want the two limits to stay equal. Keeping the existing eligibility and
freeze checks prevents a fix that cannot land from blocking other work.
