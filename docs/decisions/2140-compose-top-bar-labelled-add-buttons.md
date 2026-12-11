# 2140 — Compose top bar: the same two labelled buttons as Swift

Decision: the Compose desktop top bar labels its buttons "Add Existing Project" and "New Project"
(`NewProjectWords.addExistingButton` / `newProjectButton`, matching decision 2133). "New Project" is
disabled when `canStartNewProject` is false, the condition the window uses to refuse a start.
Tags `add-project` and `new-project` stay.
