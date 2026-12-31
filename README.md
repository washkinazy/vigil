# Vigil

An idle manager with a caffeine switch for Niri. Vigil handles screen blanking,
locking, and suspend, and pauses automatic actions for application activity or
manual keep-awake.

## Setup

Requires Niri with `ext-idle-notify` v2, systemd/logind, and a locker that
confirms the session is locked. The default playback and recording observers
use PipeWire's `pw-dump`, included in Fedora's `pipewire-utils` package.

By default, Vigil starts `wm-lock.service` and verifies that it uses
`Type=notify`. It waits for the unit to become active before treating the
session as locked. Set `lock-unit` in `general` to use a different notify unit.

For a custom locker, declare a named `command` in `general` and select it
with `locker` in place of `lock-unit`. The command must return success only
once the session is locked. It must tolerate repeated or concurrent requests
and succeed when the session is already locked. Vigil aborts its own suspend
request if the command fails or exceeds `lock-timeout`. A lock request such as
`loginctl lock-session` returns before the locker confirms readiness.

### Fedora COPR

Install Vigil from [washkinazy/vShell](https://copr.fedorainfracloud.org/coprs/washkinazy/vShell/).

```sh
sudo dnf copr enable washkinazy/vShell
sudo dnf install vigil
```

COPR publishing is opt-in, so the available RPM can lag behind GitHub releases.
To build the current code, see [From source](#from-source).

The RPM installs the user services and ships the example configuration under
`/usr/share/doc/vigil/`. Vigil uses built-in defaults when its configuration
file is absent.
To customize them, create `${XDG_CONFIG_HOME:-$HOME/.config}/vigil/config.kdl`
using [config.example.kdl](config.example.kdl) as a reference, then run
`vigild --check-config`. An explicitly supplied `--config` file must exist.

Upgrade with `sudo dnf upgrade vigil`. If switching from a source install, check
`systemctl --user cat vigil.service` and `command -v vigild`. Remove the old
Vigil user unit overrides and binaries if they shadow the RPM, and keep your
configuration. Run `systemctl --user daemon-reload` after removing overrides.

For an installation with a `config.toml`, put your settings in `config.kdl`
and run `vigild --check-config` before restarting the service. Vigil loads
`config.kdl` or uses the built-in defaults if the file is absent.

### From source

Build with Rust (edition 2024) and `just`:

```sh
cargo fetch --locked
just install
vigild --check-config
```

This installs binaries to `~/.local/bin` and user service files to
`${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/`. It copies the example to
`${XDG_CONFIG_HOME:-$HOME/.config}/vigil/config.kdl` if that file is missing.
Installation preserves an existing `config.kdl`. Start the service separately.

### Start the service

After upgrading, run `systemctl --user restart vigil.service`; restart the tray
with `systemctl --user try-restart vigil-tray.service` if it is running.

For a source build, use `just smoke` to test against the current desktop in
dry-run mode. When you're ready to switch, stop your previous idle manager and
audio inhibitor, then start Vigil:

```sh
systemctl --user start vigil.service
```

The user services require `WAYLAND_DISPLAY` in systemd's user environment.
Start Vigil from a Niri session that imports its environment into systemd.
[Niri session setup](https://niri-wm.github.io/niri/Getting-Started.html)

To start Vigil with Niri, add the following:

```kdl
spawn-at-startup "systemctl" "--user" "start" "vigil.service"
```

## Use

```sh
vigilctl status
vigilctl explain suspend     # show why an action is waiting or inhibited
vigilctl toggle              # toggle keep-awake
vigilctl keep-awake 30m      # pause idle actions for 30 minutes
vigilctl automatic          # turn off keep-awake
vigilctl reload             # apply configuration changes
```

There is one keep-awake switch. A new duration replaces the previous one; toggling
it off or restarting the daemon clears it. Application activity still applies
when keep-awake is off. See `vigilctl --help` for all commands.

Use `vigilctl status --json` for machine-readable status. The `explain` command
accepts `display`, `lock`, or `suspend`.

For a tray button, start `vigil-tray.service` alongside `vigil.service` and enable
your panel's tray module. Click to toggle; scroll up to enable keep-awake or down
to disable it.
Right-click for 30/60/90-minute pauses and the remaining pause time.
The tray shows Automatic, Keep awake, or Paused with the inhibition reason.
It shows Unavailable if it cannot get the daemon's status.
If upgrading from a setup that used `vigilctl waybar` or `vigilctl waybar --watch`,
remove the custom module from your panel configuration and enable its built-in
tray module.

## Configuration

Vigil uses KDL v2. Define named commands in `general`, with each executable and
argument as a separate string. Reference a command by name from `locker`,
`run`, or `resume`. Vigil executes the argument list directly.

A successful `vigilctl reload` resets idle timers and preserves keep-awake.
Reload keeps the current configuration if the new file is invalid. Wait for
any running action to finish and wake blanked displays before reloading. To
restore the built-in defaults, remove the standard config and reload a daemon
started without an explicit `--config`.

The top-level `screen-off`, `lock`, and `suspend` actions measure their
`at` times from inactivity. The defaults are 15, 20, and 30 minutes
respectively. Use `at="off"` to disable an automatic action.
`screen-off` can run a named command and run its `resume` command when the
display should wake. `suspend` can override its default command with `run`.

`on-ac` and `on-battery` can each override any of the three action timeouts.
Omitted timeouts inherit the top-level values. When a power source change alters
an unfinished action's timeout, that action starts a fresh countdown and keeps
any later retry deadline. Vigil reads power state from UPower when overrides are
configured and uses the top-level timeouts whenever power state is unavailable.

```kdl
on-ac {
    suspend at="45m"
}
on-battery {
    screen-off at="5m"
    lock at="10m"
    suspend at="15m"
}
```

### Named idle steps

A top-level `step` runs a named command after its `at` timeout. An optional
`resume` command reverses the step when input returns, the system resumes from
sleep, or a display inhibitor takes effect. Use `at="off"` to disable a step.
Steps use the `screen-off` inhibitor scope, so a suspend-only inhibitor still
allows dimming. A successful step runs once per idle period. The last display
inhibitor clearing starts a fresh countdown. The daemon attempts cleanup in
reverse order when several steps have run.

For a built-in backlight, use its device name from
`brightnessctl --class=backlight --list`. Add the two commands to your existing
`general` block and add the step at the top level. Replace `intel_backlight`
with your device name.

```kdl
general {
    command "dim-display" "vigilctl" "brightness" "dim" "backlight" "intel_backlight" "20"
    command "restore-display" "vigilctl" "brightness" "restore" "backlight" "intel_backlight"
}

step "dim" at="4m" {
    run "dim-display"
    resume "restore-display"
}
```

For an external DDC/CI monitor, use `ddc` in place of `backlight` and use its
unique serial number from `ddcutil detect` in place of the device name. The helper
needs `brightnessctl` or `ddcutil` with access to the selected device.
It saves the previous brightness, dims only when the display is brighter than
the target, and restores the saved level only while the display is still at the
dimmed level. Configure one brightness step per device, since the helper keeps
one snapshot for each device. Use the full path to `vigilctl` if the service
cannot find it on its `PATH`. [Brightnessctl](https://github.com/Hummer12007/brightnessctl) ·
[DDC display selection](https://www.ddcutil.com/display_selection/)

Run and resume commands should finish their changes before exiting. With a
`resume` command configured, Vigil also attempts cleanup if a run fails or
the daemon shuts down normally. The resume command should tolerate an incomplete
run and repeated calls. After an abrupt daemon stop, the brightness helper's
restore command can recover its saved level for the current login session.
If a step is still active, wake the session and let it restore before reloading.
Use `vigilctl status` to check step state and errors.

### Per-app playback inhibition

Use an `app` rule in `activity` to override the playback scope for a specific
application. While Spotify is playing, this rule delays automatic suspend but
still lets the screen turn off and the session lock.

```kdl
activity {
    app "spotify" "com.spotify.Client" {
        inhibit "suspend"
    }
}
```

Each string after `app` is an alias for the same rule. Matching is exact and
ASCII case-insensitive. For PipeWire playback, Vigil checks the application ID,
process binary, then application name and uses the first matching alias. For
MPRIS, use the part of the bus name after `org.mpris.MediaPlayer2.`, including
any instance suffix. Unmatched playback uses `audio-scope` or `media-scope`.
Recording and other active inhibitors still apply their own scopes.
If PipeWire is unavailable, Vigil combines the scopes of its enabled playback
and recording sources until it reconnects.

## Idle behavior

- PipeWire playback/recording and MPRIS playback pause all automatic actions by default.
- To opt in to fullscreen detection, put `fullscreen "geometry"` in `activity`. It
  uses Niri's fullscreen flag when available and falls back to visible window
  geometry. The fallback can mistake borderless windows for fullscreen.
- Manual keep-awake and compositor/logind idle inhibitors pause all actions by
  default. Use `audio-scope`, `recording-scope`, and `media-scope` to
  configure playback and recording scopes.

Input and resume reset idle timers. When the last inhibitor for an action clears,
that action starts a fresh idle timeout. Explicit lock/suspend commands bypass
activity inhibition. Vigil confirms the lock before initiating suspend, even
when the automatic lock timer is disabled. For sleep requested elsewhere,
Vigil attempts to lock within logind's delay window. Sleep can proceed if that
attempt fails.

The PipeWire observer looks for running, actively linked playback. It skips
streams marked muted and the known `speech-dispatcher-dummy` and `sd_dummy`
streams. A qualifying stream can still carry silence. MPRIS reacts to players
reporting `Playing` independently of PipeWire mute state and treats music and
video alike. Backend warnings appear in `vigilctl status`.

## Development

```sh
just check   # formatting, Clippy, tests, build, docs
just smoke   # isolated dry-run against the current desktop; no session actions
```

Rustfmt and Clippy are required for `just check`. Builds use the committed lockfile
and cached dependencies. `vigild --dry-run` observes activity without executing
session actions; use a separate `--socket` when another instance is running.

[MIT license](LICENSE).
