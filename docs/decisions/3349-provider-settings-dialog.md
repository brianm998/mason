# 3349: the Compose and Android Provider settings dialog follows the Swift design

Decision: the dialog reads `GET /providers/{name}/models` through a raw request and sends the typed `SetTierModel` and `SetProviderLabel` commands, kept as named pending targets (`tier-model:<adapter>/<tier>/<level>`, `provider-label:<name>`) so the control shows "Saving model…" and a refusal beside it, like the provider cards. The mapping stays per adapter and the dialog says so. The ? popovers are menus anchored to the ? button; effort and project overrides are read-only, an override links to the project's settings.

Choosing a model that does not take the cell's effort drops the effort; the daemon's `note` is shown in the dialog.
