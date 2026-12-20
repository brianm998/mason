# 3097: Double-click on a project card shows only that project

Decision: the whole card takes a double-click that calls `showProject`; single clicks stay on
the inner controls only. Alternative (a single click on the card) was rejected because the card
is a large target and an accidental click would change the filter. iOS and Android phone are
marked todo with reasons in `clients/features.toml`.
