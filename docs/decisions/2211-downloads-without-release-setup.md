# 2211: downloads line for projects without a release setup

Decision: `ReleasesView.downloads` carries the project-wide totals (CI "other" releases left out,
matching the Downloads page default) when the project names a GitHub repo and has no trains. The
clients put it on the stand-in "not set up" train, so the existing line, tracking text and click are
reused unchanged. No repo: unset, nothing drawn.

Not verified: nothing was built or run when this was written.
