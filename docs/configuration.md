# Configuring Vigil

## Configuration reference

Vigil reads KDL v2 from `${XDG_CONFIG_HOME:-$HOME/.config}/vigil/config.kdl`.
Start with the [example config](../config.example.kdl) or add blocks to your current
file. Select a locker and a suspend command. Vigil can select display power
commands for your compositor.

Use quoted whole numbers for durations, such as `"30s"`, `"5m"`, or `"1h"`.

### Check and reload your configuration

Use `vigild --check-config` to validate the standard file or add
`--config /path/to/config.kdl` to check a draft. Configurations must be regular
files no larger than 1 MiB. Wait for in-flight actions and step cleanup to
finish and wake blanked displays before running `vigilctl reload`. Vigil keeps
using the current configuration while reading the new file and applies it
only if it is valid and the session is ready. A successful reload resets idle
timers and preserves the manual pause.

Use `vigilctl status` to check timers, step state, and backend warnings.

### Start with a complete config

This configuration calls Waytumbler to lock, selects display power commands
for the current compositor, and asks systemd to suspend. Use the absolute path
to `waytumbler` if the systemd user service's `PATH` does not include your
installation directory.

```kdl
general {
    command "waytumbler-lock" "waytumbler" "lock"
    command "sleep" "systemctl" "suspend"
    locker "waytumbler-lock"
}

screen-off at="15m"
lock at="20m"
suspend at="30m" {
    run "sleep"
}
```

### Display power

With `screen-off at="15m"`, Vigil finds the IPC endpoint that matches the
current `WAYLAND_DISPLAY` at startup and after a configuration reload. It uses
the corresponding compositor command for each display power action.

| Compositor | Command used | Session environment |
| --- | --- | --- |
| Niri | `niri msg action power-off-monitors` or `power-on-monitors` | `WAYLAND_DISPLAY` and `NIRI_SOCKET` |
| Umbriel 1.1 | `umbriel msg dpms-off` or `dpms-on` | `WAYLAND_DISPLAY` and the default IPC socket, or a matching `UMBRIEL_SOCKET` |
| Hyprland 0.57 (Lua) | `hyprctl dispatch` with the DPMS dispatcher | `WAYLAND_DISPLAY` and `HYPRLAND_INSTANCE_SIGNATURE` |

When running `vigil.service`, import the listed variables into the systemd user
manager from the graphical session before starting the service. For example,
in Hyprland run `systemctl --user import-environment WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE`.
`vigild --check-config` validates the file without a live compositor.
At startup and reload, automatic mode requires a matching compositor endpoint.

If you already have `run` and `resume` commands, Vigil continues to use that
pair. To switch to automatic mode, remove both references from `screen-off`.
For a custom setup or another compositor, define both commands in `general`
and reference them in `screen-off`. For example, to control only `DP-1` in Umbriel,
add these commands to your existing `general` block.

```kdl
command "monitors-off" "umbriel" "msg" "dpms-off" "DP-1"
command "monitors-on" "umbriel" "msg" "dpms-on" "DP-1"
```

Then use both references in your timer.

```kdl
screen-off at="15m" {
    run "monitors-off"
    resume "monitors-on"
}
```

When migrating from another idle manager, remove its overlapping display power,
lock, and suspend hooks before starting Vigil. Fullscreen detection through
compositor IPC is a separate option for Niri.

### Built-in actions

| Top-level block | Example `at` | Settings |
| --- | --- | --- |
| `screen-off` | `"15m"` | Automatic by default. Set both `run` and `resume` to override |
| `lock` | `"20m"` | The locker is selected in `general` |
| `suspend` | `"30m"` | Required `run` command reference for suspension |

Action times count from inactivity. Set `at` in both `screen-off` and
`suspend`. If you omit the `lock` block, Vigil uses 20 minutes. Set `at="off"`
to disable an automatic timer. Input and system resume reset idle timers.
Explicit lock and suspend commands bypass activity inhibition. Vigil confirms
the lock before initiating suspend, even when the automatic lock timer is
disabled. When another service requests sleep through logind, Vigil attempts
to lock during logind's delay window. Sleep can proceed if that attempt fails.
Disabling a timer keeps manual lock, wake, and suspend available.

### Choose a locker

Vigil decides when to lock. Your locker owns the lock screen and handles
unlocking. Vigil calls the same locker for the idle lock timer, for
`vigilctl lock`, and before initiating suspend. If it cannot confirm the
lock, it cancels its own suspend request.

Select a command with `locker`, as in the [Waytumbler example](#start-with-a-complete-config).
The command must handle repeated or concurrent requests and return success only
after confirming the lock. `waytumbler lock` waits for compositor confirmation.
`vigild --check-config` validates the file. After applying your configuration,
run `vigilctl lock` when you're ready to lock the session and verify that the
installed locker confirms the lock before relying on idle suspend.

### Shared commands and session settings

Declare commands in `general` with a name followed by the executable and its
arguments as separate strings. Action and step blocks use the command name
in `run` and `resume`.

| Setting | Default | Behavior |
| --- | --- | --- |
| `locker` | Required unless you set `lock-unit` | Selects a named command that confirms the session is locked |
| `lock-unit` | Required unless you set `locker` | Selects an existing systemd user service with `Type=notify` that reports readiness once locked |
| `lock-timeout` | `"10s"` | Bounds the custom locker or the wait for a notify unit to become active |
| `retry` | `"30s"` | Sets the delay before retrying a failed idle action or step command |
| `idle-hint` | `"off"` | A duration enables logind IdleHint export once observed, uninhibited idle reaches that threshold |

### Activity and inhibition

| Setting in `activity` | Default | Effect |
| --- | --- | --- |
| `audio` | `#true` | Observe PipeWire playback |
| `recording` | `#true` | Observe PipeWire recording |
| `media` | `#true` | Observe players reporting `Playing` over MPRIS |
| `audio-scope` and `recording-scope` | All three actions | Set which automatic actions PipeWire playback and recording can delay |
| `media-scope` | `"screen-off" "suspend"` | Set which automatic actions MPRIS playback can delay |
| `fullscreen` | `"disabled"` | `"geometry"` enables fullscreen inhibition through Niri IPC using its fullscreen flag with a geometry fallback |
| `poll` | `"2s"` | Interval for reconciling logind idle inhibitors and, when enabled, Niri output geometry |

To let MPRIS playback delay automatic locking, add `"lock"` explicitly under
`activity`, for example `media-scope "screen-off" "lock" "suspend"`. Changing
`media-scope` leaves the PipeWire scopes in place. An `app` rule can opt in
an individual player and applies to both playback observers when it matches.

This example lets the screen blank and lock during playback while keeping
the display on during microphone recording. It applies the same playback
scope to PipeWire and MPRIS.

```kdl
activity {
    audio #true
    audio-scope "suspend"
    media #true
    media-scope "suspend"
    recording #true
    recording-scope "screen-off" "lock" "suspend"
}
```

An `app` rule replaces the default playback scope for matching PipeWire and
MPRIS reports. It takes one or more exact, ASCII case-insensitive aliases and
one nonempty `inhibit` action list. PipeWire checks application ID, process
binary, and application name in that order. MPRIS matches the part of the bus
name after `org.mpris.MediaPlayer2.`, including any instance suffix. Recording
continues to use its own scope.

PipeWire playback must be running and actively linked. Vigil skips streams
marked muted and known dummy streams. MPRIS uses the player's reported state
independently of PipeWire mute state. If PipeWire is unavailable, Vigil
combines the scopes of its enabled playback and recording sources until it
reconnects. Fullscreen detection can mistake a borderless window for fullscreen
when it falls back to geometry. Leave fullscreen detection disabled when using
a different compositor.

Inhibitors are independent. Each action stays blocked until its last
applicable inhibitor clears, then starts a fresh idle countdown. A manual
pause and compositor or logind idle inhibitors cover all actions.

### Power overrides

Use optional `on-ac` and `on-battery` blocks for built-in action times. Each
block overrides only its declared `at` values. Unknown power state uses the
top-level times. The override source is UPower.

A power change gives unfinished actions with changed timeouts a fresh
countdown. Any later retry deadline still applies.

### Named steps

A top-level `step` has a unique name, an `at` time, a `run` command reference,
and an optional `resume` command reference. Set `at="off"` to disable it.
Steps use the `screen-off` inhibitor scope and run once per idle period,
with a fresh countdown after display inhibitors clear.

Use `resume` for effects that should be reversed after input, sleep resume,
or a display inhibitor. Cleanup is attempted in reverse application order,
including on normal shutdown and after a failed run that may already have
changed state. Use synchronous commands and make resume safe to repeat.

## Example workflows

These examples extend the [complete config](#start-with-a-complete-config).
Merge their nodes into your current KDL. For example, add an app rule inside
an existing `activity` block. Validate the resulting file with
`vigild --check-config` before running `vigilctl reload`.

### Keep music playing while the screen locks

Use a suspend-only playback scope for Spotify. Other playback keeps its
existing scope. A different active inhibitor can still keep the screen on.

```kdl
activity {
    app "spotify" "com.spotify.Client" {
        inhibit "suspend"
    }
}
```

While Spotify plays, check `vigilctl explain suspend` for the inhibitor and
`vigilctl explain lock` for the lock timer. The suspend countdown restarts when
the last suspend inhibitor clears.

### Shorten idle times on battery

Set a base policy, then override only the timers that differ on AC or
battery. In this workflow, Vigil handles display blanking and lock on AC
with its normal timers. On battery, it blanks at 5 minutes, locks at
10 minutes, and suspends at 15 minutes.

```kdl
on-ac {
    suspend at="off"
}

on-battery {
    screen-off at="5m"
    lock at="10m"
    suspend at="15m"
}
```

The base gives you a 30-minute suspend timer when UPower cannot report the
power source.

### Dim before blanking and restore on return

This built-in backlight example dims to 20 percent after four minutes. Replace
`intel_backlight` with the device shown by `brightnessctl --class=backlight --list`.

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

For a DDC/CI monitor, change both command definitions to use the `ddc` backend
and the monitor's unique ASCII serial from `ddcutil detect`. Select one
brightness step per device. The helper restores the previous level while the
display is still at the level it set, and preserves a different level you set
after dimming. After an abrupt daemon stop, you can run the same restore
command to recover the saved level during the current login session.

The helper needs access to the selected device through `brightnessctl` or
`ddcutil`. Use the full path to `vigilctl` in the command definitions if the
user service cannot find it on its `PATH`. [DDC display selection](https://www.ddcutil.com/display_selection/)

### Pause automatic actions for a fixed time

Run `vigilctl pause 30m` for a presentation or a timed session. Run
`vigilctl automatic` or left-click the tray icon to end the pause early.
Hover over the tray icon to see the current mode and remaining time.
Use `vigilctl status` for the list of active inhibitors. When a pause ends,
normal activity inhibitors and idle countdowns apply.
