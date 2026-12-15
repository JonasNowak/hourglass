# AGENTS.md — Hourglass Developer & Agent Guide

**Hourglass** is a local-only Pomodoro focus timer for Linux implementing [`spec.md`](./spec.md). Everything runs on-device with SQLite persistence, a session D-Bus API, a GTK4/libadwaita floating card UI, an optional `/etc/hosts` blocker daemon, and a shell-agnostic **Linux system tray** (`org.kde.StatusNotifierItem` + `com.canonical.dbusmenu`).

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
│   ├── hourglass-app/              # `hourglass` binary: daemon, D-Bus IPC, CLI, MCP server, GTK4/Adw GUI, SNI tray, audio
│   └── hourglass-blocker/          # `hourglass-blocker` binary: root Unix-socket helper for /etc/hosts (§7)
├── packaging/                      # nFPM spec (`nfpm.yaml`), AUR (`aur/PKGBUILD`, `aur/.SRCINFO`), systemd service, and postinstall hook
├── scripts/                        # Packaging (`package.sh`) and AUR updater (`update-aur.sh`) scripts
├── .github/workflows/              # CI (`ci.yml`) and multi-arch release runner (`release.yml`)
└── data/
    ├── dev.hourglass.Hourglass.desktop  # Freedesktop desktop entry
    ├── style.css                   # GTK4 stylesheet (compiled into `hourglass` via include_str!())
    └── icons/                      # App (`hourglass*.svg`) and UI symbolic (`hg-*.svg`) icons
```

### Key Architectural Boundaries
- **`hourglass-core` must remain 100% headless and deterministic.** Never add wall-clock syscalls, filesystem I/O, D-Bus, or GTK dependencies to `hourglass-core`. All engine methods take an explicit `now: i64` Unix timestamp and return `Vec<EngineEvent>`.
- **`hourglass-store`** owns SQLite persistence (`settings`, `tags`, `sessions`, and the crash-recovery `TimerSnapshot` containing `willCompleteAt`).
- **`hourglass-app`** (`bin = "hourglass"`) acts as both the single-instance daemon and the CLI client:
  - Running `hourglass` (or `hourglass --background` / `--headless`) acquires `dev.hourglass.Timer` at `/dev/hourglass/Timer` on the session D-Bus. If already owned, `hourglass` calls `Show` on the running daemon and exits `0` (`--headless` exits `1`).
  - Running `hourglass <subcommand>` (`status`, `start`, `pause`, `toggle`, `skip`, `reset`, `mini`, `stats`, `today-stats`, `quote`, etc.) talks to `dev.hourglass.Timer` over D-Bus, auto-spawning `hourglass --background` (or `--headless` if no `WAYLAND_DISPLAY`/`DISPLAY`) when the bus name has no owner.
  - Running `hourglass mcp` launches a built-in stdio JSON-RPC 2.0 Model Context Protocol server (`crates/hourglass-app/src/mcp.rs`) exposing 16 tools and 5 resources over `dev.hourglass.Timer` for AI agents.
  - Every state transition persists the snapshot to SQLite, atomically writes `$XDG_RUNTIME_DIR/hourglass/status.json`, syncs `hourglass-blocker`, and broadcasts updates to D-Bus signals (`Event`, `StatusChanged`), GTK windows, and the `ksni` system tray.
- **`hourglass-blocker`** (`bin = "hourglass-blocker"`) is an optional privileged helper (`crates/hourglass-blocker/deploy/hourglass-blocker.service`) listening on `/run/hourglass-blocker.sock` (override via `HOURGLASS_BLOCKER_SOCKET`). It rewrites only lines between `# BEGIN hourglass blocker` and `# END hourglass blocker` in `/etc/hosts`. The user daemon degrades gracefully if the socket is absent.

---

## 2. Dependencies

### Build Dependencies
- **Toolchain**: Rust (`rustc` / `cargo`, edition 2021), `gcc` (C compiler for bundled SQLite), `pkg-config`.
- **System C libraries** (queried via `pkg-config` when building `hourglass-app`):
  | `pkg-config` name | Minimum | Arch (`pacman`) | Fedora (`dnf`) | Debian / Ubuntu (`apt`) | Used by |
  |---|---|---|---|---|---|
  | `gtk4` | `>= 4.10` | `gtk4` | `gtk4-devel` | `libgtk-4-dev` | `gtk4` crate (`v4_10` feature) |
  | `libadwaita-1` | `>= 1.5` | `libadwaita` | `libadwaita-devel` | `libadwaita-1-dev` | `libadwaita` crate (`v1_5` feature) |
  | `alsa` | `>= 1.2` | `alsa-lib` | `alsa-lib-devel` | `libasound2-dev` | `rodio` (`alsa-sys` audio output) |

- **Bundled / Pure-Rust (no system `-devel` packages needed)**:
  - **SQLite**: `rusqlite` uses `features = ["bundled"]` and compiles SQLite from C source.
  - **D-Bus & System Tray**: `zbus` v5 (`async-io` + `blocking-api`) and `ksni` (`async-io` + `ayatana`, no `tokio`) implement D-Bus IPC and `StatusNotifierItem` in pure Rust.
  - **Audio assets**: None—chimes and metronome ticks are synthesized in `crates/hourglass-app/src/gui/audio.rs`.

### Runtime Dependencies
- **Session D-Bus** (`dbus-broker` / `dbus-daemon`): Required for `dev.hourglass.Timer` IPC, `ksni` `org.kde.StatusNotifierWatcher` system tray registration, and `org.freedesktop.Notifications`.
- **Any Linux desktop / panel with a StatusNotifierItem tray**: Works identically under Quickshell / Ryoku, KDE Plasma, GNOME (AppIndicator), Waybar, XFCE, Swaybar, etc. No shell-specific plugin is required.
- **Optional DNS cache tools** (used best-effort by `hourglass-blocker` as root): `resolvectl` (`systemd-resolved`) or `nscd`.

---

## 3. Working & Testing Safely

### Running the Test Suite (Important PTY / Polkit Quirk)
Always run the full workspace test suite detached from the controlling terminal:

```sh
setsid cargo test --workspace </dev/null
```

**Why `setsid ... </dev/null` is required:**
`crates/hourglass-blocker/tests/service.rs` spawns the `hourglass-blocker` binary and exercises `enable`/`clear`. Internally, `hourglass-blocker` calls `resolvectl flush-caches` (ignoring exit status). When run as an unprivileged user with an attached TTY/PTY, `resolvectl` launches Polkit's interactive `pkttyagent` password prompt on `/dev/tty`, stalling the helper past the test's 5-second socket read timeout (`WouldBlock`). Detaching from the TTY via `setsid ... </dev/null` makes `resolvectl` fail fast without prompting.

### Running Per-Crate Tests & Checks
```sh
# Fast headless domain & §14 acceptance tests (17 tests, zero I/O)
cargo test -p hourglass-core

# SQLite store round-trip tests in tempdirs (5 tests)
cargo test -p hourglass-store

# App & tray renderer unit tests
cargo test -p hourglass-app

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
  - Prefer adding deterministic tests in `crates/hourglass-core/tests/acceptance.rs`, `crates/hourglass-store/tests/store.rs`, or `crates/hourglass-app/src/gui/tray.rs`.
  - Note that `hourglass --headless --db /tmp/test.db` still requests `dev.hourglass.Timer` on the active `DBUS_SESSION_BUS_ADDRESS` and will exit `1` while the desktop daemon is running. Pass `--db <temp-path>` only when running inside a private D-Bus session or when the live daemon is intentionally stopped (`App::open(Some(db_path))` also skips writing `$XDG_RUNTIME_DIR/hourglass/status.json`).

---

## 4. Rebuilding, Installing & Reloading Locally

### Local Install Paths
| Artifact | Installed Path | Source in Repo |
|---|---|---|
| Main binary (`hourglass`) | `~/.local/bin/hourglass` | `crates/hourglass-app` (`target/release/hourglass`) |
| Desktop launcher | `~/.local/share/applications/dev.hourglass.Hourglass.desktop` | `data/dev.hourglass.Hourglass.desktop` |
| Autostart entry (optional) | `~/.config/autostart/dev.hourglass.Hourglass.desktop` | Managed by Settings → "Launch at login" |
| App / notification icons | `~/.local/share/icons/hicolor/scalable/apps/hourglass{,-break}.svg` | `data/icons/hourglass{,-break}.svg` |
| Symbolic UI icons | `~/.local/share/icons/hicolor/scalable/actions/*.svg` | `data/icons/*.svg` |
| SQLite database | `~/.local/share/hourglass/hourglass.db` | Managed at runtime (`$XDG_DATA_HOME/hourglass/hourglass.db`) |
| Runtime status file | `$XDG_RUNTIME_DIR/hourglass/status.json` | Written atomically by daemon; removed on `SIGINT`/`SIGTERM`/quit |
| Root blocker (optional) | `/usr/local/bin/hourglass-blocker` + `/etc/systemd/system/hourglass-blocker.service` | `crates/hourglass-blocker/` |

### Standard Rebuild & Live Daemon Restart
> **Note on CSS:** `data/style.css` is embedded at compile time via `include_str!("../../../../data/style.css")` in `crates/hourglass-app/src/gui/mod.rs`. Any edit to `data/style.css` requires `cargo build --release` and restarting `hourglass`.

```sh
# 1. Build optimized release binary (LTO thin + stripped)
cargo build --release

# 2. Install binary, desktop entry, and icons atomically
install -Dm755 target/release/hourglass ~/.local/bin/hourglass
install -Dm644 data/dev.hourglass.Hourglass.desktop \
  ~/.local/share/applications/dev.hourglass.Hourglass.desktop
install -Dm644 -t ~/.local/share/icons/hicolor/scalable/apps \
  data/icons/hourglass.svg data/icons/hourglass-break.svg
install -Dm644 -t ~/.local/share/icons/hicolor/scalable/actions \
  data/icons/hg-*.svg data/icons/hourglass-stats-symbolic.svg
gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor || true

# 3. Gracefully stop the running daemon (SIGTERM cleans up status.json;
#    running countdowns survive restart via persisted `willCompleteAt` in SQLite)
pkill -TERM -x hourglass || true

# 4. Relaunch background tray daemon in the active desktop session
nohup ~/.local/bin/hourglass --background >/dev/null 2>&1 &

# 5. Verify daemon is back online
~/.local/bin/hourglass status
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

## 5. Linux System Tray & Desktop Integration

### System Tray (`crates/hourglass-app/src/gui/tray.rs`)
Hourglass lives directly in the standard Linux system tray via `ksni` (`org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` + Ayatana extensions), with zero dependency on any specific desktop shell:

1. **Dynamic ARGB32 Icons (`icon_pixmap`)**: Renders 24×24 and 48×48 anti-aliased icons directly via Cairo for all five §5.6 icon styles (`Default`, `Classic`, `Solid`, `Circular`, `ProgressBar`), with live remaining-time progress, break color tinting, and paused badge. Leaving `icon_name` empty guarantees every SNI host renders the dynamic icon consistently without relying on an external icon cache.
2. **Resilient Registration**: Uses `ksni::TrayMethods::assume_sni_available(true)` with the `async-io` backend (no `tokio` runtime needed) so Hourglass registers cleanly even if launched at login before the panel starts, and re-registers automatically after shell/panel restarts.
3. **Tray Controls**:
   - **Left-click (`activate`)**: Toggles main window visibility (passing `XDG_ACTIVATION_TOKEN` via `set_startup_id` for Wayland focus).
   - **Middle-click (`secondary_activate`)**: Toggles Start / Pause (respecting Commitment Mode).
   - **Context menu (`dbusmenu`)**: Live phase/countdown header, today's focus count / minutes / streak summary, Start/Pause/Resume, Skip, Restart cycle, Tag & Preset submenu, Show/Hide Hourglass, Mini timer, Statistics, Settings, and Quit.
   - **Tooltip & AppIndicator label**: Tooltip displays live phase/title, remaining time, cycle position, today's totals, and streak; `XAyatanaLabel` surfaces the live countdown on AppIndicator-compatible panels.

### Window & Theme Invariants
1. **Application ID (`dev.hourglass.Hourglass`)**: Both `MainWindow` (380×256 card, resizing smoothly for the in-window 176×72 pill, statistics, and settings views) and `MiniWindow` (`Hourglass Mini`, 176×72) belong to the `adw::Application` with ID `dev.hourglass.Hourglass`, matching `dev.hourglass.Hourglass.desktop`'s `StartupWMClass`.
2. **Hide-to-Tray Lifecycle**: Closing `MainWindow` or `MiniWindow` (or pressing `Esc` on the timer view) hides the window rather than exiting (`app.hold()` keeps the tray + D-Bus daemon alive). Only **Quit Hourglass** (tray menu, overflow menu, or `Ctrl+Q`) shuts down the tray cleanly and exits.
3. **Live GTK4 / libadwaita Palette**: `data/style.css` derives all colors from standard GTK4 named variables (`@window_bg_color`, `@window_fg_color`, `@card_bg_color`, `@accent_color`, `@accent_bg_color`), and Cairo canvases sample `.hg-accent-probe` so Hourglass adapts automatically to any Linux desktop theme and dark/light preference.
4. **Autostart**: Toggling "Launch at login" in Settings writes/removes `~/.config/autostart/dev.hourglass.Hourglass.desktop` (using `--background` when "Show window at launch" is off).

---

## 6. Code & Spec Change Checklist

1. Check [`spec.md`](./spec.md) (especially §3.3 status JSON, §4 transitions/Commitment Mode, §5.6 tray icon, §8.5 3-day streak rule, §11 CLI/D-Bus contract, and §14 acceptance checklist) before altering behavior.
2. Implement domain logic in `hourglass-core` first and add/update deterministic tests in `crates/hourglass-core/tests/acceptance.rs`.
3. Keep CLI mutating subcommands (`cli.rs`) and D-Bus mutating methods (`dbus.rs`) returning `app.status_dto_json()`.
4. Run `setsid cargo test --workspace </dev/null` and `cargo clippy --workspace --all-targets`.
5. Rebuild and install local artifacts per **§4** above when UI, CSS, tray, or icons change.
