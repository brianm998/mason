<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3876: On the phone's Landing lists, rows slide only to change order

Task #3783.

## Decision

A row that arrives opens and fades in, and a row that leaves shuts and fades out, so the rows and
headings below follow it. The shared placement slide is used only when rows that stay change their
order. A change of a row's text, a batch's phase for one, animates nothing.

## Why

A shutting row already moves what is below it on every frame; a placement slide on top would trail
behind it. A phase text that wraps onto another line must not set the page moving.

Stage pages and the Hosts cards (#3782) are unchanged: there a removed row goes at once and the
rest slide.
