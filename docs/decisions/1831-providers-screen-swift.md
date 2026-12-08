# 1831: Providers screen in the Swift monitor

Status: accepted (pending owner approval of the `clients/features.toml` entry)

## Decision

The Swift monitor's usage page becomes the Providers screen, built on the existing `usage` view (`ProviderStatus`, including `availability` and `measured`) and the daemon's `/providers`, `/providers/order`, `/llm/policy`, `/providers/{name}/pause|resume|test` and `/tasks/{id}/move` endpoints, sent through the monitor's raw command. No protocol change.

## Why

- A card's fields already exist in `ProviderStatus`; adding a new view would duplicate them.
- A task waiting at a limit is recognised from its `why_waiting` sentence ("waiting for X limit") because the protocol carries it only as text. If the sentence changes, the offer disappears (safe failure); a structured field would be better.
- Test needs an existing account, so the dialog's Test saves the account and then tests it.

## Not verified

No Swift build or test was run in this session.
