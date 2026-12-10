# Compose routing mode picker

Decision: the Compose Providers header shows the routing mode as text with hover help plus a
Change button opening a menu, rather than a segmented control, so each mode's help can sit on its
menu item. Mode names and help are in `ProviderRouting` in the Compose core so Swift can copy them.

Why: matches the policy control beside it; one extra GET `/llm/routing` on refresh avoids
changing the `/providers` view.
