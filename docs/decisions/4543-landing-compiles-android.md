# 4543: landing compiles the Android module

Decision: `android-unit` is in the landing `clients` tier, and the suite has a `build`
(`:android:compileDebugUnitTestKotlin`), so the landing build floor compiles the module too.

Why: `clients/compose/settings.gradle.kts` includes `:android` only with `-Pmason.android=true`, so
`compose-clients` and `compose-build` never compiled it, and batch 2941 landed an app that did not
build. The tier alone is not enough: under `verify = "after"` a task that lands alone, and a batch
folded onto a moved base, run lint and the build floor before the push, not the tiers.

Cost: both run only when the impact map picks `android-unit` (the Android module, core, `*.kts`,
`schemas/**`). The test step now runs the compile first, under a `compile` slot.

Not chosen: `-Pmason.android=true` on `compose-build`, which would need the Android SDK for every
compose change, the desktop monitor's included.
