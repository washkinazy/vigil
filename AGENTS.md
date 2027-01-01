# Working on Vigil

Vigil is a Rust session idle manager for Linux Wayland desktops. Target Fedora
and Niri first. The intended scope includes idle timers, activity-based and manual
inhibition, locking, display power, sleep/resume coordination, and status output.
Read [README.md](README.md) before changing behavior. Check `config.example.kdl`
for supported settings.

- Keep service code here, system installation in the Fedora setup repository,
  and user preferences/session startup in chezmoi.
- Do not edit other repositories unless the task calls for integration changes.
- Preserve unrelated working-tree changes. Complete the PR workflow for finished
  changes unless the user asks to keep them local.
- Do not select a license or claim compatibility with untested compositors.

## Repository map

- `crates/vigil-core/` owns configuration defaults and validation, policy,
  timers, and the control protocol types.
- `crates/vigild/` owns the daemon, control socket, Wayland and D-Bus adapters,
  activity observers, and action execution.
- `crates/vigilctl/` owns the CLI and tray. Policy decisions
  come from the daemon.
- `packaging/` and `scripts/` contain the user units, RPM spec, installer, and
  integration checks. `.github/workflows/` defines CI, releases, and COPR.

## Documentation patterns

### README

- Open with one sentence that describes the app's job and any platform or
  desktop integration users need to know about. Describe visible behavior,
  such as following the desktop theme. Keep toolkit internals with developer
  documentation.
- Put day-to-day use first. Show how to open or start the app, then explain
  commands and controls in the order users encounter them. Describe saved
  settings, configuration paths, and startup behavior when they matter to
  a user's workflow.
- Make platform and protocol requirements easy to find. List the platforms
  and versions actually tested, what was tested, and any platform-specific
  integrations. Link to detailed configuration and command documentation.
- Separate local development, local installation, and distro packages where
  supported. Show the host tools and commands for the development loop and
  the runtime dependencies for the installed app. For container builds,
  keep the native build dependency list in the Containerfile or Dockerfile.
- Show the package repository and install command in the distro package
  section. Link to the release runbook if there is one. When revising the
  overview or usage, preserve the existing install and development guidance
  and update it when its commands or requirements change.

### Supporting documentation

- **Configuration guide.** Start with one descriptively named Markdown file
  in `docs/`, such as `docs/configuration.md`. Keep the setting reference and
  common workflows together until there is enough material to justify a split.
  Explain required settings, optional defaults, and how to validate and apply
  changes. Include real configuration in fenced code blocks. Reuse portions
  of the shipped example where that makes a workflow easier to follow, and say
  where a partial example fits. Label external tools in examples and distinguish
  required user choices from built-in defaults.
- **Command reference.** Keep `--help` to the command and option synopsis.
  Put detailed behavior, arguments, and examples in an installed man page.
  Update the man page and help together when the CLI changes.
- **Maintainer runbooks.** Keep a short runbook near the tooling when maintainers
  need steps to configure, run, or troubleshoot it. Link to workflow files,
  package settings, and release history for details they already record. Keep
  publish destinations in the publishing configuration.
- **Review.** Update the relevant docs and shipped examples when behavior,
  defaults, or supported options change. Check commands and config examples
  against the current implementation, and validate them with the app's own
  checker when available.

## Branch and review workflow

1. Work on a feature branch. Use `codex/` for agent-created branches unless
   the user requests another prefix. Preserve unrelated edits.
2. Read the affected code and define scope, assumptions, and acceptance checks
   before implementing. For substantial changes headed to a PR, assign planning
   and implementation to separate agents where available. Keep changes and
   follow-up fixes on the same branch.
3. Test the implementation, then review the tested diff for correctness,
   security, maintainability, and repository conventions. Assign testing and
   final audit to separate agents where available. Fix findings, rerun affected
   checks, and review the fixes. Keep handoffs, audit findings, and validation
   outcomes in chat.
4. For completed changes, push the feature branch and open a PR targeting
   `main` with the change summary and validation results. Use a Conventional
   Commit title. Release Please handles version changes in its generated PR.
5. Monitor the required `CI` check and any other required checks for the reviewed
   PR head. Diagnose failures, fix the branch, and verify the updated head. If
   `main` advances, update the branch and rerun validation as needed.
   Owner-authored PRs and Cargo-only Dependabot PRs merge automatically after
   validation. For other PRs, squash-merge through GitHub using a head-commit
   guard with CLI merges. Verify the merge, sync local `main`, and check the
   version files.

Documentation-only PRs use the lightweight `CI` merge gate. A documentation-only
push to `main` skips the release workflow and COPR.

## Architecture and implementation

- Keep deterministic policy and domain state in `vigil-core`.
- Put desktop I/O, event loops, scheduling, and action adapters in `vigild`.
- Keep `vigilctl` a control/status client, not a second policy engine.
- Inject elapsed time and observations into policy; use monotonic time for timers.
- Model display blanking, locking, and suspension independently.
- Track inhibitor identity, reason, action scope, and expiration. Multiple reasons
  must compose correctly; removing one must not release another's inhibition.
- Prefer protocol events to polling. Document any polling interval and its cost.
- Verify native protocol support and installed versions before adding integrations.
- Use typed argument lists for subprocesses, not interpolated shell commands.
- Keep errors contextual. Avoid panics in daemon paths and distinguish unavailable
  backends from inactive devices or applications.
- Add dependencies when needed, keep `Cargo.lock`, and document native libraries.
- Treat control requests, desktop protocol messages, subprocess output, paths,
  and configuration as external inputs. Bound message sizes and lifetimes,
  maintain control socket access checks, and escape labels for their destination.
- Keep configuration defaults, `config.example.kdl`, and user documentation
  aligned. Use the same parser for startup, `--check-config`, and reload. Keep
  the last valid configuration when a reload fails.
- Add compatibility aliases or migrations for changed interfaces only when
  the user explicitly requests them.
- Keep unsafe code forbidden in first-party crates unless a concrete integration
  requires a reviewed, narrowly scoped exception with documented invariants.

## Session behavior

- An open or uncorked stream is not sufficient evidence of active playback.
  Explicitly cover dummy streams, paused streams, muted playback, and disconnects.
- Fullscreen detection must use an authoritative compositor signal where possible.
  Geometry matching is an approximation, never an undisclosed equivalent.
- Inhibit automatic actions without silently suppressing explicit user commands.
- Confirm lock completion before suspension. Process launch success is not lock
  confirmation. Handle locker failure and timeout explicitly.
- Design external sleep preparation around bounded delay inhibitors; do not hang
  a system sleep request indefinitely waiting for a failed locker.
- Preserve and restore owned state, including optional Redshift changes, without
  overwriting subsequent user decisions. Do not implement automation as blind toggles.
- Define inhibitor-release grace behavior, restart recovery, and resume handling
  before enabling timers that perform real actions.
- The status API must expose actual policy decisions, active reasons, remaining
  timers, and degraded backend state. Do not show simulated success as live state.
- Avoid collecting clipboard contents, camera frames, audio samples, keystrokes,
  or unnecessary window titles. Escape external labels in UI output.

## Validation

Run checks appropriate to the change:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo build --workspace --locked --offline
cargo doc --workspace --no-deps --locked --offline
```

Report missing tools, unavailable dependencies, and environment-blocked checks.
Do not change dependencies merely to make an offline check succeed.
Run `cargo audit --deny unsound --deny yanked` after updating dependencies.
For changes outside Markdown, the required GitHub `CI` check includes the
RustSec audit of `Cargo.lock`.

- Use injected clocks and fake adapters for policy and action tests.
- Cover overlapping inhibitors, expiration, activity resumption, stale events,
  backend disconnect/reconnect, lock failure, and suspend/resume ordering.
- Run CLI smoke checks for supported flags and explicit failure of unsupported
  commands. Do not add tests that merely restate constants or placeholder types.
- Use private runtime directories and test fixtures that contain no personal
  content. Run private-bus tests in CI when local SELinux enforcement and
  `NoNewPrivs` prevent starting a test D-Bus session.
- Use dry-run/read-only integration checks by default. Do not lock the user's
  session, turn off displays, suspend, alter Redshift, or replace running idle
  services during validation unless that integration exercise is authorized.
- Keep the user's existing idle services in place until a migration is requested
  and the replacement's required behavior has been validated.
