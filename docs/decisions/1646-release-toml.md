# 1646: `.mason/release.toml` is data parsed by a pure crate

Status: accepted (task 1683; decision 1644 is the design record).

## Decision

How a project releases is described in `.mason/release.toml`, parsed by `crates/releases` with `toml_edit` (no serde, no I/O). One parse reports every problem with its line and field. The file is read from the base commit and is in the Pipeline editor's `Files`.

## Why

Tags, version files, build numbers and workflows differ per project (a Rust CLI, a macOS app released from a script, ReelVault's four clients), so none may be hard-coded. Following `landing.toml` keeps one way to read and edit project files.

## Consequences

- Destinations are private only and there is no publish key: the parser refuses a Play `production` or open track and any key or kind that would make a build public, so no later task can reach a public release through configuration.
- A tag pattern must contain `{version}` and `{build}`; `legacy_tags` must contain `{version}` and not `{build}`.
- Later tasks (#1685, #1686, #1694, #1703) use the field names in `docs/releases.md`.

## Choices

See `docs/stages/s1656.md`. Not verified there: the monitor against the fourth file.
