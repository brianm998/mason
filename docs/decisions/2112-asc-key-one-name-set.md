# 2112: one name set for the App Store Connect key

release.yml, ios-testflight.yml and release.toml use `ASC_KEY_P8` (.p8 text), `ASC_KEY_ID` and
`ASC_ISSUER_ID`. The `APPLE_API_*` names are retired because the setup prompt and the owner's
secrets already use the ASC set, and a second set made a followed setup produce unsigned builds.
`scripts/package/notarize.sh` keeps its `APPLE_API_*` environment variables; the workflow fills
them from the ASC secrets. See s2337.

release.yml's key staging writes raw .p8 text as it is and base64-decodes anything else, because
the setup prompt (shared with the templates, which decode) shows how to make a base64 copy; either
form the owner pasted works.

The checks of release.yml's text (`release_workflow.py`, `repo_release_toml.rs`) skip themselves
when `.mason/run.json` is present and release.yml lacks `secrets.ASC_KEY_P8`: a remote run of an
unlanded task carries the base branch's workflows (decision 2019), as s1110 and s1631 handle.
