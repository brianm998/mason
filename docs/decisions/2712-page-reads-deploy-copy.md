# 2712: the download page reads a release copy made at deploy

Status: accepted (owner decision).

The Pages workflow writes `site/release.json` from the latest release with its own token; the page
reads it first and uses the live API only when it is missing. Anonymous browser calls share a
60-an-hour limit per network and were refused often. A refusal now says "rate limit".
