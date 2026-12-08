# 1905: The downloads line on the card follows the data's clock

"Tracking since" shows when `as_of_ms - tracking_since_ms` is under 30 days, using the numbers in the view rather than the viewer's clock, so both monitors give the same text for the same data and the tests need no clock. Dates are formatted in UTC by hand. The click on the line is a disabled button behind one constant until the Downloads page (D6) exists. On the desktop Compose monitor the as-of time is a visible small line, because a tooltip area was not used; Swift uses `.help`.
