<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3710: when the Compose sidebar list does not animate

## Context

`animateItem` animates every insert, removal and move, including the first view of a list, a project
change and a reconnect. An item that is removed fades with the spec it was last composed with, so
dropping the spec in the same change does not stop it.

## Decision

The lazy list is keyed by `SidebarListEpoch`: project, the connections the sidebar and releases views
came over, whether each has arrived, and the search. When one changes the list is a new one, with
nothing to move or fade. The scroll state is held outside the key.

## Consequences

Item-local state (hover) is lost when the epoch changes, and the visible items are composed again on
each search keystroke.
