# 1849: Providers screen in the Compose monitor

Status: accepted (pending owner approval of the `clients/features.toml` change)

## Decision

The Compose monitor's usage page becomes the Providers screen, with the same behaviour and wording as the Swift monitor (decision 1831), using the existing `usage` view and the daemon's `/providers` endpoints through the raw command. No protocol change.

## Why

- Client parity: the feature entry `providers-page` lists compose as todo.
- The waiting-task offer parses the `why_waiting` sentence, as Swift does; a structured field would be better.
- Drag uses a handle with pointer gestures; the drop place comes from the measured card heights (`dropIndex`, tested).

## Not verified

The UI was not run against a daemon; Gradle ran only through run_check.
