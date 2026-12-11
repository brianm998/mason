# 2114: release jobs update apt through one helper

A 403 from packages.microsoft.com (preinstalled, unused by release steps) failed `apt-get update` in a dry run. All three release steps now call `scripts/package/apt-update.sh`: drop the Microsoft source, run `apt-get update -o Acquire::Retries=3`, retry the command up to 3 times. No `|| true`, so an Ubuntu archive failure still fails the job. `release_workflow.py` rejects a direct `apt-get update`. Touches `.github/workflows/**`, which needs owner approval.
