<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1857: the Releases sidebar block and page draw what the view carries

The daemon's `ReleasesView` (#1690) is per project and has counts, not lists. So the block shows
the selected project's trains, and the page draws what exists. Where the task asked for more, the
page says "The list is not in the view yet." rather than invent items.

Needs a proto and daemon addition, for the owner to approve and file:
- the drafts' GitHub URLs (`DraftsSummary` has a count and the newest version only);
- the items behind the four counts and `superseded` (landed since public, since last build, in
  flight, waiting with blocker chains, not counted);
- minutes in `PlanProgress` (the building line says "build 14 of 22 steps", not minutes);
- a view for every project at once (`Subscribe.project` is single-valued), for one row per project.

`SETUP_SETTING_UP` (the task names only configured and not set up): the card reads "Setting up"
and the gear is disabled; #1692 decides what it opens.

`clients/features.toml` gains `releases-page` and `releases-sidebar-page`. It is a trust file, so
this change waits for the owner's approval.
