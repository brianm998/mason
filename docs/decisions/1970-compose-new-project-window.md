# 1970: the Compose New Project wizard mirrors the Swift one over core state

Decision: the Compose wizard is a separate `Window` whose state lives in `MonitorModel.newProject` (an immutable `NewProjectState`, replaced on every change), with the rules and the words in `core` exactly as in the Swift MonitorCore (decision 1967).

## Why

Closing the window must keep the session open, so the state outlives the view. Keeping the Create rules, notice decoding and words in core lets tests cover them without a screen, and keeps the two clients word for word the same.

## Consequences

- The wizard's chat is the model's one owner-session dialog; the plain owner-session dialog is not drawn while it is the wizard's session, and the window takes the chat back when it is shown again.
- The session's steps have their own dialog view: the card Instructions dialog is bound to a task and card.
- `[feature.new-project]` in `clients/features.toml` keeps `compose = "todo"` until the owner approves flipping it (protected file).
