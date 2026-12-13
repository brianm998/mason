# 2289: One release run per tag: dispatch only

Status: accepted.

The train pushes the tag, then `locate`s the provider's run for it and `start`s (dispatches) one
if none is found yet. With `push: tags` as well, the push run and the dispatched run raced and
both built and uploaded. `release.yml` now triggers only on `workflow_dispatch`. Chosen over
changing MASON's dispatch because the inputs (version, build, dry_run) only exist on a dispatch,
and the daemon needs no change (so no clash with #2548). Cost: a hand-pushed tag starts nothing;
docs/RELEASING.md says to dispatch by hand.

The e2e jobs sign with a throwaway key through `MASON_MINISIGN_PUBKEY`, so the signature path of
install.sh is tested without the release secret. Not verified on a runner.
