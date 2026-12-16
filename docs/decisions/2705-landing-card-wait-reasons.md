# 2705: Landing card wait reasons

Decision: one function (`landing::wait_reasons`) owns the "why is this task kept behind
another" text; the progress note and the landing card both read it. A later planned group whose
tasks are kept apart from an earlier group is labelled as following that batch, because it
cannot form when the window ends. `ends` and `window_left_s` are left as they were so clients
keep working.
