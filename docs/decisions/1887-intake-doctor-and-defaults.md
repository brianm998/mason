# 1887: intake is visible in doctor and a shared tracker is asked about at setup

Doctor shows the intake counts beside the tracker line, and warns when `require_label = true` has no `ignore_labels`, because that combination marks a shared tracker whose other pipeline's issues would flood the candidate list. Setup (`mason init`, the wizard) asks once, for a GitHub tracker, whether it is shared, and writes both keys then. The wizards stay generic: the daemon sends the questions. Counts that the status does not carry (needs-you, waiting on reporter) are omitted, not guessed.
