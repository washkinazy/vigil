# COPR publishing

When Release Please creates a GitHub release and publishing is enabled, the
workflow queues an RPM build from the release's `vX.Y.Z` tag. It checks that
the tag and package versions agree before submitting the build.
[COPR workflow](../.github/workflows/copr.yml)

## Enable publishing

In GitHub's **Settings → Secrets and variables → Actions**, add the following:

- **Secret** `COPR_CONFIG` holds the COPR API configuration, including the
  `[copr-cli]` section. Use credentials with permission to submit builds.
  [COPR API configuration](https://copr.fedorainfracloud.org/api/)
- **Variable** `COPR_PUBLISH_ENABLED` set to `true` enables both release-triggered
  and manual submissions. Leave it unset to pause submissions while GitHub
  releases continue.

In COPR, enable the desired Fedora build targets. Disable package auto-rebuild
and any old push webhook so GitHub Actions is the only submitter.

## Submit or rebuild an existing tag

Enable publishing, then open **Actions → Build COPR release → Run workflow**.
Select `main` and supply the existing `vX.Y.Z` tag.

The submission job prints a COPR build URL and exits once the build is queued.
Use that URL to check the RPM build and publication status. If the submission
job fails, rerun it. If COPR accepts the submission but the build fails, inspect
the COPR log before submitting the tag again.
