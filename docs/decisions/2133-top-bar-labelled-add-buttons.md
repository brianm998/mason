# 2133 — Top bar: two labelled buttons instead of "+" and a chevron menu

Decision: adding a project is two plain buttons that carry their names, "Add Existing Project" and
"New Project". The icon-only "+" and the one-entry chevron menu could not be told apart.
The buttons are fixed size, so the provider cards squeeze first. Labels are constants in
`NewProjectWords` so the Compose client uses the same words.
