# 2112: one name set for the App Store Connect key

release.yml, ios-testflight.yml and release.toml use `ASC_KEY_P8` (raw .p8 text), `ASC_KEY_ID` and
`ASC_ISSUER_ID`. The `APPLE_API_*` names are retired because the setup prompt and the owner's
secrets already use the ASC set, and a second set made a followed setup produce unsigned builds.
`scripts/package/notarize.sh` keeps its `APPLE_API_*` environment variables; the workflow fills
them from the ASC secrets. See s2337.
