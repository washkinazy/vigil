# Vigil

An idle manager for Wayland sessions. Vigil handles
screen blanking, locking, and suspend, and pauses automatic actions for
application activity or on request.

Vigil requires systemd/logind and a Wayland compositor that exposes
`ext-idle-notify` v2.

## Tested compositors

| Compositor tested | Idle tracking | Optional fullscreen inhibition |
| --- | --- | --- |
| Niri 26.04 | `ext-idle-notify` v2 | Niri IPC via `NIRI_SOCKET` with `fullscreen "geometry"` |

A Niri dry run verified that the Wayland idle and fullscreen IPC observers
could connect. Fullscreen inhibition is disabled by default.
[Activity settings](docs/configuration.md#activity-and-inhibition)

## Setup

The default playback and recording observers use PipeWire's `pw-dump`,
included in Fedora's `pipewire-utils` package.

Before starting Vigil, configure a locker plus commands for monitor power and
suspend. The example uses Visor for locking, Niri for monitor power, and
systemd for suspend. [Complete configuration](docs/configuration.md#start-with-a-complete-config)

### Fedora COPR

Vigil builds for Fedora 45 and Fedora Rawhide. Install it from
[washkinazy/wayland-utils](https://copr.fedorainfracloud.org/coprs/washkinazy/wayland-utils/).

```sh
sudo dnf copr enable washkinazy/wayland-utils
sudo dnf install vigil
```

Each new release created by Release Please queues a COPR build. To build the
current code, see [From source](#from-source).

The RPM installs the user services and ships the example configuration under
`/usr/share/doc/vigil/`. To set up Vigil, create
`${XDG_CONFIG_HOME:-$HOME/.config}/vigil/config.kdl` using
[config.example.kdl](config.example.kdl), then run `vigild --check-config`.

Upgrade with `sudo dnf upgrade vigil`. If switching from a source install, check
`systemctl --user cat vigil.service` and `command -v vigild`. Remove the old
Vigil user unit overrides and binaries if they shadow the RPM, and keep your
configuration. Run `systemctl --user daemon-reload` after removing overrides.

For an installation with a `config.toml`, put your settings in `config.kdl`
and run `vigild --check-config` before restarting the service. If an older KDL
config relied on implicit commands, add them before restarting.

### From source

Build with Rust (edition 2024) and `just`:

```sh
cargo fetch --locked
just install
```

This installs binaries to `~/.local/bin`, the `vigilctl(1)` manual to
`~/.local/share/man/man1/`, and user service files to
`${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/`. Create and check your
`config.kdl` before starting Vigil. [Configuration guide](docs/configuration.md)

### Start the service

After upgrading, run `systemctl --user restart vigil.service`; restart the tray
with `systemctl --user try-restart vigil-tray.service` if it is running.

For a source build, use `just smoke` to test against the current desktop in
dry-run mode. When you're ready to switch, stop your previous idle manager and
audio inhibitor, then start Vigil:

```sh
systemctl --user start vigil.service
```

Start Vigil after your Wayland session has imported `WAYLAND_DISPLAY` into
systemd's user environment. [Niri session setup](https://niri-wm.github.io/niri/Getting-Started.html)

To start Vigil with Niri, add the following:

```kdl
spawn-at-startup "systemctl" "--user" "start" "vigil.service"
```

## Use

```sh
vigilctl status
vigilctl explain suspend     # show why an action is waiting or inhibited
vigilctl toggle              # toggle the manual pause
vigilctl pause 30m           # pause idle actions for 30 minutes
vigilctl automatic           # clear the manual pause
vigilctl reload             # apply configuration changes
```

Vigil keeps one manual pause. A new pause replaces the previous one. Clearing it
returns to the usual application activity rules. See `man vigilctl` for command
details.

Use `vigilctl status --json` for machine-readable status. The `explain` command
accepts `display`, `lock`, or `suspend`.

For a tray button, start `vigil-tray.service` alongside `vigil.service` and enable
your panel's tray module. Left-click to switch between **Automatic** and
**Paused manually**. Hover to see the current mode. Panels that display
tooltip details also show inhibition reasons. The tray shows **Unavailable**
when it cannot get the daemon's status. Use `vigilctl pause 30m` for a timed pause.
If upgrading from a setup that used `vigilctl waybar` or `vigilctl waybar --watch`,
remove the custom module from your panel configuration and enable its built-in
tray module.

## Configuration

See the [configuration guide](docs/configuration.md) for KDL settings, idle
behavior, and example workflows.

## Development

```sh
just check   # formatting, Clippy, tests, build, docs
just smoke   # isolated dry-run against the current desktop; no session actions
```

Rustfmt and Clippy are required for `just check`. Builds use the committed lockfile
and cached dependencies. `vigild --dry-run` observes activity without executing
session actions; use a separate `--socket` when another instance is running.

[MIT license](LICENSE).
