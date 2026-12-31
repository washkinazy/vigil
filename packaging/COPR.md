# Releases and COPR

Merge ordinary PRs using Conventional Commit squash titles:

- `fix: ...`: patch release (`0.1.0` → `0.1.1`).
- `feat: ...`: minor release (`0.1.0` → `0.2.0`).
- `feat!: ...` or a `BREAKING CHANGE:` footer: minor before 1.0, major after 1.0.
- `docs: ...`, `test: ...`, and `chore: ...`: no release on their own.

Release Please maintains one release PR with the next version and changelog.
The release workflow enables squash auto-merge only for the generated, same-repository
release branch with the pending-release label, a version-only diff, and the
repository owner as author. GitHub waits
for the required `CI` check and an up-to-date branch before merging. Owner-authored
PRs and Cargo-only Dependabot PRs are squash-merged once ready and all applicable
checks, including required `CI`, have passed on the current head. Other authors’
PRs require a manual merge. Merging the release PR creates `vX.Y.Z` and a GitHub
release. With COPR publishing enabled, the same Actions workflow submits that tag to
[washkinazy/vShell](https://copr.fedorainfracloud.org/coprs/washkinazy/vShell/)
using `copr-cli buildscm` and `rpkg`. The RPM source URL points to the version
tag as well.

Both release-triggered and manual submissions require the repository variable
`COPR_PUBLISH_ENABLED` to be set to `true`. An unset or different value skips
COPR submission while GitHub release creation continues.

## One-time setup

1. In GitHub **Settings → Secrets and variables → Actions**, add:
   - `RELEASE_PLEASE_TOKEN`: a fine-grained GitHub PAT restricted to this repo,
     with **Contents**, **Pull requests**, and **Issues** read/write permissions.
     This lets release PRs run validation; the built-in `GITHUB_TOKEN` suppresses
     workflows triggered by its own changes. Approve the token if required by
     the repository owner/organization.
   - `COPR_CONFIG`: the complete INI configuration from the
     [COPR API configuration](https://copr.fedorainfracloud.org/api/), including
     the `[copr-cli]` section. Its account must have build permission on
     `washkinazy/vShell`.
   - Under **Variables**, set `COPR_PUBLISH_ENABLED` to `true` when you want to
     enable submissions.
2. Enable the desired Fedora targets in `washkinazy/vShell`. The workflow
   requests build networking with each submission. If the `vigil` package
   uses **Auto-rebuild** or an old COPR push webhook, disable them so releases
   are submitted once, by Actions.
3. Enable repository auto-merge and apply `.github/main-ruleset.json` as a GitHub
   branch ruleset. It requires PRs, resolved review threads, and the `CI` check
   from GitHub Actions; it prevents deletion and force pushes with no bypass actors.
   Use squash merges with Conventional Commit titles and require the CI
   checks for every PR. Checked auto-merge uses the same repository-scoped token
   so the squash merge triggers Release Please. Generated release PRs run version
   and release-config validation; their Fedora matrix is skipped only when the
   diff contains release metadata alone. CI-only changes also skip the Fedora
   matrix. Rust, dependency, packaging, build/install script, and unrecognized
   changes run the full matrix.
   Markdown-only PRs use the lightweight classification and `CI` gate.
   Other PRs also run workflow validation and CI-selection tests, RustSec, and
   release-config validation. `Check Vigil` runs for PRs and manual dispatch.
   A Markdown-only push to `main` skips release and COPR jobs.

## Dependency updates

Dependabot checks the root Cargo workspace every Monday, including transitive
crates. It groups patch and minor updates and opens separate PRs for major
updates. Enable Dependabot alerts and security updates in the repository’s
security settings. Advisory-triggered fixes use their own group and can open
between weekly checks. Both kinds of PR require full Rust CI, including RustSec.
Their `fix(deps)` titles let merged updates enter the Release Please workflow.

No per-release changes to COPR's Committish or spec settings are required.
The submission passes all source settings each time:

| Setting | Automatic value |
| --- | --- |
| Clone URL | `https://github.com/washkinazy/vigil.git` |
| Committish | Newly created `vX.Y.Z` tag |
| Subdirectory | `packaging` |
| Spec file | `vigil.spec` |
| Build method | `rpkg` |
| Project | `washkinazy/vShell` |

The submission job prints the COPR build URL and exits after queuing it;
GitHub submission success does not mean the COPR build has finished. COPR signs
and publishes successful RPMs in the existing repository. If submission fails,
rerun the failed job. To publish an existing tag after a pause, retry a failed
COPR build, or deliberately rebuild a tag, enable COPR publishing and run
**Actions → Build COPR release → Run workflow** on `main` and supply an existing
`vX.Y.Z` tag. The tagged checkout must contain the version checker and matching
package version. A rerun can queue another build for the same tag.

## Version files

`VERSION` holds the shared product version. Release Please updates it alongside
`Cargo.toml`, the three local packages in `Cargo.lock`, `packaging/vigil.spec`,
and `CHANGELOG.md`. Crates continue to inherit the workspace version. CI checks
that they agree and rejects a COPR tag that differs from the package version.
The release manifest is Release Please's bookkeeping; release PRs update it
alongside the version files.

The simple strategy with targeted TOML updates preserves the virtual workspace's
inherited versions; the Rust strategy does not support that layout reliably.
Keep RPM `Release` at `1` for these upstream releases. Packaging fixes that need
a new published package use `fix(packaging): ...` and receive a patch version.
Dependency updates never rewrite unrelated locked versions during a release bump.

No service is enabled, started, or restarted by the release workflow. Switching
an existing local installation to the RPM remains a separate migration.

References: [Release Please](https://github.com/googleapis/release-please-action),
[COPR SCM builds](https://docs.copr.fedorainfracloud.org/user_documentation.html#scm).
