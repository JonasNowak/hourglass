# AGENTS.md — Hourglass Developer & Agent Guide

**Hourglass** is a local-only Pomodoro focus timer for Linux/Wayland implementing [`spec.md`](./spec.md). Everything runs on-device with SQLite persistence, a session D-Bus API, a GTK4/libadwaita floating card UI, an optional `/etc/hosts` blocker daemon, and native integration with **MangoWM** and **Noctalia**.

Treat [`spec.md`](./spec.md) as the functional source of truth (section references like `§4.1` or `§11.2` throughout the codebase map directly to it).

---

## 1. Workspace Architecture

Cargo workspace (`resolver = "2"`, Rust edition 2021):

```
hourglass/
├── spec.md                         # Functional specification & §14 acceptance checklist
├── crates/
│   ├── hourglass-core/             # Pure, headless timer engine (zero I/O, zero UI, deterministic time)
│   ├── hourglass-store/            # SQLite persistence ($XDG_DATA_HOME/hourglass/hourglass.db)
│   ├── hourglass-app/              # `hourglass` binary: daemon, D-Bus IPC, CLI client, GTK4/Adw GUI, tray, audio
│   └── hourglass-blocker/          # `hourglass-blocker` binary: root Unix-socket helper for /etc/hosts (§7)
├── data/
│   ├── style.css                   # GTK4 stylesheet (compiled into `hourglass` via include_str!())
│   └── icons/                      # App (`hourglass*.svg`) and UI symbolic (`hg-*.svg`) icons
└── plugins/
    └── noctalia/hourglass/         # Noctalia Luau plugin (bar widget + 2 desktop widgets, plugin_api = 43)
```

### Key Architectural Boundaries
- **`hourglass-core` must remain 100% headless and deterministic.** Never add wall-clock syscalls, filesystem I/O, D-Bus, or GTK dependencies to `hourglass-core`. All engine methods take an explicit `now: i64` Unix timestamp and return `Vec<EngineEvent>`.
- **`hourglass-store`** owns SQLite persistence (`settings`, `tags`, `sessions`, and the crash-recovery `TimerSnapshot` containing `willCompleteAt`).
- **`hourglass-app`** (`bin = "hourglass"`) acts as both the single-instance daemon and the CLI client:
  - Running `hourglass` (or `hourglass --background` / `--headless`) acquires `dev.hourglass.Timer` at `/dev/hourglass/Timer` on the session D-Bus. If already owned, `hourglass` calls `Show` on the running daemon and exits `0` (`--headless` exits `1`).
  - Running `hourglass <subcommand>` (`status`, `start`, `pause`, `toggle`, `skip`, `reset`, `mini`, `stats`, `today-stats`, `quote`, etc.) talks to `dev.hourglass.Timer` over D-Bus, auto-spawning `hourglass --background` (or `--headless` if no `WAYLAND_DISPLAY`/`DISPLAY`) when the bus name has no owner.
  - Every state transition persists the snapshot to SQLite, atomically writes `$XDG_RUNTIME_DIR/hourglass/status.json`, syncs `hourglass-blocker`, and broadcasts updates to D-Bus signals (`Event`, `StatusChanged`), GTK windows, and the `ksni` tray.
- **`hourglass-blocker`** (`bin = "hourglass-blocker"`) is an optional privileged helper (`crates/hourglass-blocker/deploy/hourglass-blocker.service`) listening on `/run/hourglass-blocker.sock` (override via `HOURGLASS_BLOCKER_SOCKET`). It rewrites only lines between `# BEGIN hourglass blocker` and `# END hourglass blocker` in `/etc/hosts`. The user daemon degrades gracefully if the socket is absent.

---

## 2. Dependencies

### Build Dependencies
- **Toolchain**: Rust (`rustc` / `cargo`, edition 2021), `gcc` (C compiler for bundled SQLite), `pkg-config`.
- **System C libraries** (queried via `pkg-config` when building `hourglass-app`):
  | `pkg-config` name | Minimum | Fedora / Aurora (`dnf`) | Debian / Ubuntu (`apt`) | Used by |
  |---|---|---|---|---|
  | `gtk4` | `>= 4.10` | `gtk4-devel` | `libgtk-4-dev` | `gtk4` crate (`v4_10` feature) |
  | `libadwaita-1` | `>= 1.9` | `libadwaita-devel` | `libadwaita-1-dev` | `libadwaita` crate (`v1_9` feature) |
  | `alsa` | `>= 1.2` | `alsa-lib-devel` | `libasound2-dev` | `rodio` (`alsa-sys` audio output) |

- **Bundled / Pure-Rust (no system `-devel` packages needed)**:
  - **SQLite**: `rusqlite` uses `features = ["bundled"]` and compiles SQLite from C source.
  - **D-Bus**: `zbus` v5 (`async-io` + `blocking-api`) implements the D-Bus wire protocol in pure Rust (no `libdbus-1-dev`).
  - **Audio assets**: None—chimes and metronome ticks are synthesized in `crates/hourglass-app/src/gui/audio.rs`.

### Runtime Dependencies
- **Session D-Bus** (`dbus-broker` / `dbus-daemon`): Required for `dev.hourglass.Timer` IPC, `ksni` `StatusNotifierWatcher` tray registration, and `org.freedesktop.Notifications`.
- **Wayland compositor & shell**: Locally **MangoWM** (`mango` / `mmsg`) + **Noctalia** (`noctalia`), which hosts the bar/desktop widgets, system tray, notifications, and live GTK4 color scheme.
- **Optional DNS cache tools** (used best-effort by `hourglass-blocker` as root): `resolvectl` (`systemd-resolved`) or `nscd`.

---

## 3. Working & Testing Safely

### Running the Test Suite (Important PTY / Polkit Quirk)
Always run the full workspace test suite detached from the controlling terminal:

```sh
setsid cargo test --workspace </dev/null
```

**Why `setsid ... </dev/null` is required:**
`crates/hourglass-blocker/tests/service.rs` spawns the `hourglass-blocker` binary and exercises `enable`/`clear`. Internally, `hourglass-blocker` calls `resolvectl flush-caches` (ignoring exit status). When run as an unprivileged user with an attached TTY/PTY, `resolvectl` launches Polkit's interactive `pkttyagent` password prompt on `/dev/tty`, stalling the helper past the test's 5-second socket read timeout (`WouldBlock`). Detaching from the TTY via `setsid ... </dev/null` makes `resolvectl` fail fast without prompting so all 27 tests finish in ~0.1s.

### Running Per-Crate Tests & Checks
```sh
# Fast headless domain & §14 acceptance tests (17 tests, zero I/O)
cargo test -p hourglass-core

# SQLite store round-trip tests in tempdirs (5 tests)
cargo test -p hourglass-store

# Hosts-file parser/rewriter unit tests (binary-only crate: use --bins, NOT --lib)
cargo test -p hourglass-blocker --bins

# Blocker socket integration test
setsid cargo test -p hourglass-blocker --test service </dev/null

# Typecheck / lint the entire workspace including GTK4 GUI
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets
```

### Protecting the Live User Session
`~/.local/bin/hourglass --background` runs continuously in the user's desktop session and owns `dev.hourglass.Timer` on the session D-Bus, backed by `~/.local/share/hourglass/hourglass.db` and `$XDG_RUNTIME_DIR/hourglass/status.json`.

- **Do NOT run mutating CLI subcommands** (`hourglass start`, `pause`, `toggle`, `skip`, `previous`, `next`, `reset`, `session`, `duration`) against the live session unless the user explicitly asks—they mutate live focus state and recorded session history.
- **Safe read-only live queries**: `hourglass status`, `hourglass today-stats`, `hourglass quote`, `hourglass tags`, `hourglass settings`.
- **Isolated testing**:
  - Prefer adding deterministic tests in `crates/hourglass-core/tests/acceptance.rs` or `crates/hourglass-store/tests/store.rs`.
  - Note that `hourglass --headless --db /tmp/test.db` still requests `dev.hourglass.Timer` on the active `DBUS_SESSION_BUS_ADDRESS` and will exit `1` while the desktop daemon is running. Pass `--db <temp-path>` only when running inside a private D-Bus session or when the live daemon is intentionally stopped (`App::open(Some(db_path))` also skips writing `$XDG_RUNTIME_DIR/hourglass/status.json`).

---

## 4. Rebuilding, Installing & Reloading Locally

### Local Install Paths on This Machine
| Artifact | Installed Path | Source in Repo |
|---|---|---|
| Main binary (`hourglass`) | `~/.local/bin/hourglass` | `crates/hourglass-app` (`target/release/hourglass`) |
| Desktop launcher | `~/.local/share/applications/hourglass.desktop` | Local XDG desktop entry (`StartupWMClass=dev.hourglass.Hourglass`) |
| App / tray icons | `~/.local/share/icons/hicolor/scalable/apps/hourglass{,-break}.svg` | `data/icons/hourglass{,-break}.svg` |
| Symbolic UI icons | `~/.local/share/icons/hicolor/scalable/actions/*.svg` | `data/icons/*.svg` |
| Noctalia plugin | `~/.local/share/noctalia/plugins/hourglass/` *(copy, not symlink)* | `plugins/noctalia/hourglass/` |
| SQLite database | `~/.local/share/hourglass/hourglass.db` | Managed at runtime (`$XDG_DATA_HOME/hourglass/hourglass.db`) |
| Runtime widget status | `$XDG_RUNTIME_DIR/hourglass/status.json` | Written atomically by daemon; removed on `SIGINT`/`SIGTERM`/quit |
| Root blocker (optional) | `/usr/local/bin/hourglass-blocker` + `/etc/systemd/system/hourglass-blocker.service` | `crates/hourglass-blocker/` |

### Standard Rebuild & Live Daemon Restart
> **Note on CSS & Icons:** `data/style.css` is embedded at compile time via `include_str!("../../../../data/style.css")` in `crates/hourglass-app/src/gui/mod.rs`. Any edit to `data/style.css` requires `cargo build --release` and restarting `hourglass`.

```sh
# 1. Build optimized release binary (LTO thin + stripped)
cargo build --release

# 2. Install atomically (`install` unlinks first, avoiding ETXTBSY while daemon runs)
install -Dm755 target/release/hourglass ~/.local/bin/hourglass

# 3. Gracefully stop the running daemon (SIGTERM cleans up status.json;
#    running countdowns survive restart via persisted `willCompleteAt` in SQLite)
pkill -TERM -x hourglass || true

# 4. Relaunch background daemon in the active Wayland/D-Bus session
nohup ~/.local/bin/hourglass --background >/dev/null 2>&1 &

# 5. Verify daemon is back online
~/.local/bin/hourglass status
```

### Updating Icons
While `gui/mod.rs` adds `<repo>/data/icons` to the in-process GTK icon search path via `CARGO_MANIFEST_DIR`, external surfaces (Noctalia tray via `ksni`, notifications, desktop launchers) resolve icons from `~/.local/share/icons/hicolor`:

```sh
install -Dm644 data/icons/hourglass.svg data/icons/hourglass-break.svg \
  ~/.local/share/icons/hicolor/scalable/apps/
install -Dm644 data/icons/*.svg \
  ~/.local/share/icons/hicolor/scalable/actions/
gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor || true
```

### Updating the Noctalia Plugin
`~/.local/share/noctalia/plugins/hourglass/` is a directory copy of `plugins/noctalia/hourglass/`. After editing `.luau`, `plugin.toml`, or translation files in the repo, sync and reload:

```sh
cp -r plugins/noctalia/hourglass/. ~/.local/share/noctalia/plugins/hourglass/
noctalia msg plugins disable hourglass/hourglass
noctalia msg plugins enable hourglass/hourglass
```

### Deploying `hourglass-blocker` (Optional, Requires Root)
```sh
cargo build --release -p hourglass-blocker
sudo install -Dm755 target/release/hourglass-blocker /usr/local/bin/hourglass-blocker
sudo install -Dm644 crates/hourglass-blocker/deploy/hourglass-blocker.service \
  /etc/systemd/system/hourglass-blocker.service
sudo systemctl daemon-reload
sudo systemctl enable --now hourglass-blocker.service
```

---

## 5. Local MangoWM & Noctalia Integration

### MangoWM Configuration (`~/.config/mango/config.conf`)
Hourglass integrates with MangoWM through two entries in `~/.config/mango/config.conf`:

```ini
# Startup daemon (launches tray + D-Bus service + status.json without opening main window)
exec_once=/home/mueslon/.local/bin/hourglass --background

# Hourglass: always floating, always on top, visible on every workspace
window_rule=is_floating:1,is_overlay:1,is_global:1,allow_csd:1,app_id:dev.hourglass.Hourglass
```

#### Window Manager Invariants (Do Not Break)
1. **Application ID (`dev.hourglass.Hourglass`)**: Both `MainWindow` (380×256 card, resizing smoothly for the in-window 176×72 pill, statistics, and settings views) and `MiniWindow` (`Hourglass Mini`, 176×72) belong to the `adw::Application` with ID `dev.hourglass.Hourglass`. Changing this ID breaks MangoWM's `window_rule` and `hourglass.desktop`'s `StartupWMClass`.
2. **Borderless CSD + Drag Handle**: Both windows set `decorated(false)` and `resizable(false)`, use CSS class `.hg-window` (`border-radius: 0; box-shadow: none;` for clean edges under MangoWM's `allow_csd:1` + blur/shadows), and wrap content in `gtk::WindowHandle` so the user can drag the floating card/pill from any non-interactive area.
3. **Fullscreen Breaks**: When `launcher.fullscreen_break` is enabled, `gui/mod.rs` calls `window().fullscreen()` on break start and `unfullscreen()` when returning to an Hourglass or resetting the cycle.
4. **Autostart Behavior**: Toggling "Launch at login" in Settings writes/removes `~/.config/autostart/dev.hourglass.Hourglass.desktop`. Under MangoWM, login startup is handled by `exec_once` in `~/.config/mango/config.conf`; if both fire, single-instance D-Bus ownership (`acquire_bus`) ensures duplicate launches exit cleanly.
5. **Inspecting & Reloading MangoWM**:
   - Inspect live Hourglass window state/geometry/app_id: `mmsg get all-clients`
   - Reload `~/.config/mango/config.conf`: press `SUPER+r` (bound to `reload_config` in `~/.config/mango/keybinds.conf`).

### Noctalia Shell Integration
Hourglass integrates with Noctalia across three layers:

1. **Live GTK4 Palette (`data/style.css` + `.hg-accent-probe`)**:
   - Noctalia dynamically writes GTK4 theme colors (`@window_bg_color`, `@window_fg_color`, `@card_bg_color`, `@accent_color`, `@accent_bg_color`) to `~/.config/gtk-4.0/noctalia.css`.
   - `data/style.css` derives all UI colors from these named GTK variables rather than hardcoded hex values, and `main_window.rs` / `stats_window.rs` sample `.hg-accent-probe` to paint Cairo canvases (cycle progress dots and bar charts) in the active Noctalia accent color. Preserve this pattern when adding UI elements.
2. **Luau Plugin (`plugins/noctalia/hourglass/`)**:
   - Entries: `hourglass/hourglass:hourglass` (bar widget), `hourglass/hourglass:timer` (desktop countdown), `hourglass/hourglass:daily` (desktop daily focus stats + streak + quote).
   - Reads `$XDG_RUNTIME_DIR/hourglass/status.json` directly:
     - Note the distinction between **pure §3.3 status JSON** (returned by CLI `hourglass status` and D-Bus methods—strictly the 7–8 fields in `spec.md` §3.3) and **`status.json`** (`App::runtime_status_value()` in `app.rs`), which adds `willCompleteAtUnix` (for drift-free 1 Hz Luau countdowns) and `pid` (checked via `/proc/<pid>/stat` so crashed daemons render `"offline"` instead of a frozen timer). Never add extra fields to `status_dto_json()`, as `crates/hourglass-core/tests/acceptance.rs` asserts the exact §3.3 schema.
   - Dispatches actions asynchronously via `~/.local/bin/hourglass` (`open`, `toggle`, `mini`, `skip`, `today-stats`, `quote`) and throttles background daemon auto-starts (`hourglass --background`) to once per 10 seconds if offline.
3. **System Tray (`ksni`)**:
   - `crates/hourglass-app/src/gui/tray.rs` publishes a `StatusNotifierItem` (`dev.hourglass.Hourglass`) consumed by Noctalia's tray widget, updating tooltip, countdown title, context menu (respecting Commitment Mode locks), and `hourglass` / `hourglass-break` icon state.

---

## 6. Code & Spec Change Checklist

1. Check [`spec.md`](./spec.md) (especially §3.3 status JSON, §4 transitions/Commitment Mode, §8.5 3-day streak rule, §11 CLI/D-Bus contract, and §14 acceptance checklist) before altering behavior.
2. Implement domain logic in `hourglass-core` first and add/update deterministic tests in `crates/hourglass-core/tests/acceptance.rs`.
3. Keep CLI mutating subcommands (`cli.rs`) and D-Bus mutating methods (`dbus.rs`) returning `app.status_dto_json()`.
4. Run `setsid cargo test --workspace </dev/null` and `cargo check --workspace --all-targets`.
5. If UI, CSS, icons, or Luau widgets changed, rebuild and sync local artifacts per **§4** above.
