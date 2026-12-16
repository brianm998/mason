# 2591: GitHub links in the Swift monitors

Decision: a pure link model in MonitorCore (`GithubLinks`) decides every link and label; views only
draw it. Task cards carry the chip on the always-present key line rather than on each status line,
so it shows at every size and cannot be clipped by a line budget. `github_links` is preferred; with
none, the older `suites[].url`, `ci.url` and `pr_url` give the same links.
