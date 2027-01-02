# Vigil

Vigil is a Wayland idle manager that blanks displays, locks the session, and
suspends, with pauses for application activity or manual control.

## Use Vigil

Check what Vigil is doing, inspect why an action is waiting, or pause automatic
idle actions.

```sh
vigilctl status
vigilctl explain suspend
vigilctl pause 30m
vigilctl automatic
```

A new manual pause replaces the current one. `vigilctl automatic` clears it
and returns to the usual activity rules. Use `vigilctl toggle` to switch the
manual pause on or off, and `man vigilctl` for all commands.

For the tray, enable your panel's tray module and run
`systemctl --user start vigil-tray.service`.
Left-click switches between **Automatic** and **Paused manually**. Hover shows
the mode and any remaining pause time. Panels that display tooltip details
also show inhibition reasons.
One tray indicator runs per desktop session.

## Requirements and tested compositors

Vigil requires systemd/logind and a Wayland compositor with `ext-idle-notify`
v2. Default playback and recording detection uses `pw-dump` from Fedora's
`pipewire-utils` package.

| Compositor tested | Idle tracking | Optional fullscreen inhibition |
| --- | --- | --- |
| Niri 26.04 | `ext-idle-notify` v2 | Niri IPC via `NIRI_SOCKET` with `fullscreen "geometry"` |
| Umbriel 1.1.0 | `ext-idle-notify` v2 | Niri only |
| Hyprland 0.57.2 | `ext-idle-notify` v2 | Niri only |

A Niri dry run verified connections to the Wayland idle and Niri fullscreen IPC
observers. Isolated sessions verified automatic display command selection on all
three compositors. On Umbriel and Hyprland, application idle inhibitors blocked
the display timer in a dry run, and virtual outputs powered off and back on.
Fullscreen inhibition is disabled by default.
[Activity settings](docs/configuration.md#activity-and-inhibition)

## Configure and start

Copy [config.example.kdl](config.example.kdl) to
`${XDG_CONFIG_HOME:-$HOME/.config}/vigil/config.kdl`. The example uses
Waytumbler, automatically selects display power for Niri, Umbriel, or Hyprland,
and uses `systemctl suspend`. See the [configuration guide](docs/configuration.md)
for locker options and custom commands.

Validate the file before starting Vigil. The session must import
`WAYLAND_DISPLAY` and its [compositor IPC variables](docs/configuration.md#display-power)
into systemd's user environment. When switching idle
managers, stop the previous service and any separate audio inhibitor before
starting Vigil.
[Niri session setup](https://niri-wm.github.io/niri/Getting-Started.html)

```sh
vigild --check-config
systemctl --user start vigil.service
```

After editing the config, run `vigild --check-config` and `vigilctl reload`.
For automatic startup in Niri, add this to your Niri config.

```kdl
spawn-at-startup "systemctl" "--user" "start" "vigil.service"
```

## Local development

Install Rust 1.89 or later, Rustfmt, Clippy, and Just. Fetch the
locked dependencies before running the checks.

```sh
cargo fetch --locked
just check
just smoke
```

`just check` checks formatting, runs Clippy and the tests, and builds the
binaries and Rust docs. `just smoke` starts an isolated dry run against the
current desktop without executing session actions. If you run `vigild --dry-run`
directly alongside a running daemon, pass a separate `--socket` path.

## Local installation

Build and install from the checkout.

```sh
cargo fetch --locked
just install
```

This installs the binaries in `~/.local/bin/`, the manual in
`~/.local/share/man/man1/`, and the user units in
`${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/`.

## Fedora RPM

Install Vigil for Fedora 45 or Fedora Rawhide.
[washkinazy/wayland-utils](https://copr.fedorainfracloud.org/coprs/washkinazy/wayland-utils/)

```sh
sudo dnf copr enable washkinazy/wayland-utils
sudo dnf install vigil
```

The RPM installs the binaries, manual, and user units. It ships the example
config in `/usr/share/doc/vigil/`. Upgrade with `sudo dnf upgrade vigil`. If switching
from a source install, check `command -v vigild` and
`systemctl --user cat vigil.service` for local overrides. Remove any that
shadow the RPM and run `systemctl --user daemon-reload`.

After either installation method updates an existing setup, restart the daemon
and the tray if it is running.

```sh
systemctl --user restart vigil.service
systemctl --user try-restart vigil-tray.service
```

[COPR publishing runbook](packaging/COPR.md)

[MIT license](LICENSE)
