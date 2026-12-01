# Hourglass — Noctalia plugin

A thin view + remote control for the Hourglass focus timer daemon
(`dev.hourglass.Timer`). The plugin renders state read from the daemon's status
file and sends commands through the `hourglass` CLI; no timer logic lives in Luau.

## Requirements

- The `hourglass` binary on PATH or in `~/.local/bin/hourglass` (the plugin
  automatically starts `hourglass --background` if it is not yet running, and
  reads `$XDG_RUNTIME_DIR/hourglass/status.json`)

## Entries

| Entry | Kind | Shows |
|---|---|---|
| `hourglass/hourglass:hourglass` | Bar widget | glyph + `m:ss · k/N`; click = open Hourglass, right-click = start/pause, middle-click = mini timer |
| `hourglass/hourglass:timer` | Desktop widget | big countdown, phase, cycle position, Start/Pause + Skip buttons |
| `hourglass/hourglass:daily` | Desktop widget | hourglasses today, focus time, streak (§8.5), quote of the day |

```sh
# from a checkout of this repo:
noctalia msg plugins source add hourglass path <repo>/plugins/noctalia/hourglass
noctalia msg plugins enable hourglass/hourglass
```

Or drop the plugin directory into `~/.local/share/noctalia/plugins/hourglass/`
(discovered as a local source) and enable it from Settings → Plugins.

## Configure

```toml
# Bar widget
[widget.hourglass]
type = "hourglass/hourglass:hourglass"

[bar.default]
end = ["hourglass"]

# Desktop widgets; position with the widget editor
[desktop_widgets.widget.hourglass_timer]
type     = "hourglass/hourglass:timer"
output   = "DP-1"
cx       = 960.0
cy       = 400.0

[desktop_widgets.widget.hourglass_daily]
type   = "hourglass/hourglass:daily"
output = "DP-1"
cx     = 960.0
cy     = 620.0
```

Plugin settings (Settings → Plugins → Hourglass):

- `hourglass_bin` — path of the `hourglass` binary (default `hourglass`)
- `status_path` — override for the status file (default
  `$XDG_RUNTIME_DIR/hourglass/status.json`)

The countdown is computed locally from the daemon's `willCompleteAtUnix`,
so the 1 Hz tick never drifts; PID liveness checks ensure a crashed daemon
renders an "offline" state instead of a frozen timer.
