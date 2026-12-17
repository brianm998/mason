# 2826: the Compose monitor's testing pause follows the Swift monitor

Decision: the Compose desktop monitor offers the testing pause with the same wording, options and request as the Swift monitor (#2815). The dialog model and banner text are pure code in the Compose core, so they are unit tested from fixtures; the view only draws them. The Landing card shows the button for owners whenever no pause is on, Home's tiles only where the daemon offers it.

- Owner request, task #2816. Not verified: gradle was not run here; layout on a real display.
- iOS and Android stay "todo" in features.toml.
