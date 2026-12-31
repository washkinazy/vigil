# COPR publishing

When Release Please creates a GitHub release, the workflow automatically queues
an RPM build from the release's `vX.Y.Z` tag. It checks that the tag and package
versions agree before submitting the build.
[COPR workflow](../.github/workflows/copr.yml)

## Configure publishing

In GitHub's **Settings → Secrets and variables → Actions**, set the
`COPR_CONFIG` secret to the COPR API configuration, including the `[copr-cli]`
section. Use credentials with permission to submit builds.
[COPR API configuration](https://copr.fedorainfracloud.org/api/)

In COPR, enable the Fedora 45 and Rawhide build targets. Disable package auto-rebuild
and any old push webhook so GitHub Actions is the only submitter.

## Submit or rebuild an existing tag

Open **Actions → Build COPR release → Run workflow**.
Select `main` and supply the existing `vX.Y.Z` tag.

The submission job prints a COPR build URL and exits once the build is queued.
Use that URL to check the RPM build and publication status. If the submission
job fails, rerun it. If COPR accepts the submission but the build fails, inspect
the COPR log before submitting the tag again.
