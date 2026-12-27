# 3922: which views a monitor session builds first

Task #4215.

A session's builds send each view as soon as it is built, so the order decides what the owner
sees first. `build_order` in `crates/daemon/src/ws.rs` is:

1. the page's own views: those outside HEADER, SIDEBAR, HOME, USAGE and RELEASES, which the
   monitors ask for on every page;
2. SIDEBAR, then HEADER;
3. the rest, in the client's order.

With no page view (Home alone, or the Releases, Health and Settings pages, which all send the
same subscription), RELEASES and then HOME are the page.

No `page` field was added to `Subscribe`: the only pages the rule cannot tell apart are those,
and putting both views first serves each. The cost is one extra view built ahead of the sidebar
on Health and Settings.

On a change of `project` or `projects`, every subscribed view is asked for again ahead of the
ordinary rebuild, except USAGE, TASK_DETAIL, CPU_HISTORY, DISK_HISTORY, RELEASE, DIAGNOSIS and
PROJECTS, which do not follow the filter. A new view kind counts as following it until listed.
