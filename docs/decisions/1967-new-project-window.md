# 1967: the New Project window is a separate scene over MonitorCore state

Decision: the wizard is a `Window` scene (not a sheet like Add Project) whose state lives in `MonitorModel.newProject` and whose rules and words are in MonitorCore.

## Why

The owner keeps working in the main window while the agent interviews them, and Close must keep the session open, so the state outlives the view. Keeping the rules (Create enablement, notice decoding) and the words in MonitorCore lets them be tested without a view and lets the Compose wizard (#2119) copy them.

## Consequences

- The session chat is the model's one owner-session dialog, so the plain owner-session sheet is suppressed while the wizard is open.
- The session's steps get their own dialog view: the card Instructions dialog is bound to a task and a card, and the session's steps carry `url`, `check` and a check result that the card protocol has no fields for.
- `clients/features.toml` gets `[feature.new-project]` (protected; owner approval needed). Compose is `todo` until #2119.
