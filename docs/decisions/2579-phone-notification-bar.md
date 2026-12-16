# 2579: one compact notification bar on the phone

The phone collapses the notifications into one bar, because three stacked rows take most of a phone
page. The bar opens a sheet that reuses `BannersView` in a `fullList` mode instead of a second row view,
so the "?" dialog, Resume, dismiss and show-hidden stay in one place. The bar, not the list, attaches
the session sheets and the update alert, so they still present when the bar is collapsed.
