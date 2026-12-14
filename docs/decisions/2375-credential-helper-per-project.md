# 2375: credential helpers are per project, and a missing one is an alert

## Context

A single global helper taken from the first registration made an https project work only because another named one, and a project with none failed silently, as infrastructure (2026-12-11, 7.5 h of failed batches).

## Decision

Each registration's `credential_helper` is written under `credential.<scheme>://<host>.helper` for its own remote. A project with an http(s) remote and no helper (or one that gives no password) raises `git-credentials:<project>`. Credential-refusal text counts as an auth failure: no infrastructure retries, the auth hold and alert apply.

## Consequences

Two projects on one host share the helpers named for that host. The probe runs a helper at start and on reload, never from the alert pass, and its output is never kept. Not verified against a real GitHub push.
