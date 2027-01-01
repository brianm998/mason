# MASON download page

Static page for GitHub Pages (deployed by `.github/workflows/pages.yml`; the owner sets
Settings > Pages > Source to GitHub Actions). `pick.js` holds the pure selection functions
(`detectPlatform`, `pickAssets`, names from `docs/RELEASING.md`); `app.js` is the DOM glue.

Test hook: open `index.html?release=test/fixture.json` from `file://` to render the fixture
release instead of the GitHub API (Chrome needs `--allow-file-access-from-files` for `fetch` on
`file://`; a `.js` file that sets `window.MASON_FIXTURE_RELEASE` works without it). Add
`&ua=<url-encoded user agent>` to pretend to be another browser.

Tests: `bash scripts/tests/pick.sh` (node, else jsc). `assets/NOTICE.md` is the mascot art notice.

Release data: the Pages workflow copies the latest release (tag, date, asset names, sizes and
URLs) into `release.json` at deploy, using its own token, and it re-runs on every published
release. `app.js` shows that copy at once, then asks the GitHub API from the browser for the
latest release, and shows GitHub's instead when its tag differs (a deploy that failed or was
missed, or a release withdrawn since). A refused call, such as a rate limit, leaves the copy on the
page. When the copy is missing the page shows only the API's answer, or why it could not get one.
With `?release=` the API is not called. `release.json` is not committed (`site/.gitignore`).
