# 3397: release packages land a task and update from the last release before they are uploaded

Decision (task 3698):

- One script, `scripts/package/e2e-installed.sh`, run by new `linux-land-e2e` and `macos-land-e2e`
  jobs on the installed binaries. `upload` drops an asset unless every job that tests it succeeded.
- The previous release is the newest published one (`releases/latest`), installed with
  `install.sh` under its real signature. This run's tarball is offered through a `file://`
  release API signed with a throwaway key, which the daemon accepts only for `file://`.
- The channel only moves forward, so a run that is not newer than the last release (a dry run, a
  rebuild) offers its tarball under the last version's next patch. The binaries keep their own
  version; the script checks it.
- No published release, or none with a tarball for the platform, skips the update phase and says
  so. Any other lookup error fails.
- The jobs take no secrets and no release environment. The job's read-only `github.token` goes only
  to the step that downloads the previous release, never to the step that runs the binaries.
- Windows is left out: the Windows step-host task adds its own run.
