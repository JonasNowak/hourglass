# Hourglass — Platform-Agnostic Focus Timer Spec

A complete functional specification for **Hourglass**, a local-only Pomodoro-style focus timer. Everything runs on-device; there is no account, no cloud, and no sync server. Platform-specific capabilities (sync, health, ambient lock-screen widgets, watch surfaces) are mapped to platform-neutral equivalents and marked **[Apple]** where the mapping is an adaptation.

---

## 1. Product summary

Hourglass is a Pomodoro-style focus timer. An **Hourglass** is one focus interval. Breaks are a **Short Break** or a **Long Break**. Hourglasses and breaks alternate in a **cycle**: *N* Hourglasses, each followed by a Short Break, ending with one Long Break.

Defaults: Hourglass 25 min, Short Break 5 min, Long Break 30 min, cycle length 4.

The app is a persistent background process with a timer UI surface (menu bar / tray / widget / lock-screen equivalent), a statistics view, and a scriptable local API. It stores all data locally.

### 1.1 Non-goals

- No server, no accounts, no subscription. Feature gates (§13) are preserved as an informational table only; all features are unlocked by default.
- No cross-device cloud sync. Statistics and timer state live in a local store. If multi-device behavior is wanted, it must be a local mechanism (§10) — never a server.

---

## 2. Architecture

```
┌──────────────────────────────┐
│ Core (headless, testable)    │
│  timer engine (§3-4)         │
│  persistence (§10)           │
│  stats/streak calc (§8)      │
│  settings store (§5)         │
│  command/query API (§11)     │
└──────────┬───────────────────┘
           │ local IPC / in-process
┌──────────┴───────────────────┐
│ Adapters (per platform)      │
│  UI: window, tray, widgets,  │
│    lock-screen/live tile     │
│  audio: chimes, metronome    │
│  notifications               │
│  blocker (§7)                │
│  external logging (§9)       │
│  automation bridge (§11)     │
└──────────────────────────────┘
```

**Hard requirement:** the Core must run with zero adapters (no UI, no sound) and still produce correct timer transitions, statistics, and API responses. This is what makes the spec platform-agnostic.

---

## 3. Domain model

### 3.1 Phases

| Phase | Internal id | Human name |
|---|---|---|
| Hourglass | `hourglass` | "Hourglass" (or the current session title) |
| Short Break | `shortBreak` | "Short Break" |
| Long Break | `longBreak` | "Long Break" |

The cycle as an ordered list: `[hourglass₁, shortBreak, hourglass₂, shortBreak, …, hourglass_N, longBreak]`, length `2N+1` sessions where `N` = cycle length (1–10).

### 3.2 Session state

| State | Meaning |
|---|---|
| `pending` | Selected session, not started. Timer shows the full duration, not counting. |
| `running` | Countdown active. |
| `paused` | Countdown stopped; remaining time kept. |

A **session** is one slot in the cycle (an Hourglass, Short Break, or Long Break occurrence). The **timer status** = current session identity + state + remaining time.

### 3.3 Core state fields (the single source of truth)

```json
{
  "phase": "hourglass",       // hourglass | shortBreak | longBreak
  "state": "running",         // pending | running | paused
  "remainingSeconds": 1234,
  "title": "Write spec",      // Hourglass sessions only; "" => default display name
  "tag": "Work",              // tag title or "" ; breaks are untagged
  "cycleProgress": 3,         // 1-based index of current session in the cycle (see §4.6)
  "cycleLength": 4,           // N = hourglasses per cycle
  "willCompleteAt": "2026-11-30T15:25:00Z"  // ISO 8601, present only when running
}
```

This is the exact `status` payload the CLI prints; a reimplementation MUST expose the same shape (§11.2).

---

## 4. Timer engine

### 4.1 Commands

Available on every platform/surface:

| Command | Behavior |
|---|---|
| **Start** | `pending → running`. If `paused`, resume from saved remaining time. |
| **Stop / Pause** | `running → paused`; remaining time kept. (Unavailable on a running Hourglass when Commitment Mode is on.) |
| **Skip** | Ends the current session and advances to the next session in the cycle as `pending` — **unless** auto-start rules apply (§4.4). During a break the UI labels this "Skip break" and the next Hourglass starts immediately when auto-start Hourglasses is on. |
| **Previous** [gated §13] | Move selection to the preceding session in the cycle, as `pending`. If the current session has already started (running/paused), restart the current session instead (back to `pending`, full duration). At the beginning of a cycle, stays on the initial Hourglass (clamps). Disabled while Commitment Mode is on. |
| **Next** [gated §13] | Move selection to the following session in the cycle, as `pending` (forward navigation always leaves it pending). Disabled while Commitment Mode is on. |
| **Restart cycle** | Return to a `pending` Hourglass at position 1. Timer does not auto-start. UI hides this control when already at the start of a pending cycle. |
| **Reset** (API name; same as Restart cycle) | See above. |

### 4.2 Countdown rules

- Countdown is wall-clock based: `willCompleteAt = now + remainingSeconds` at (re)start. Pausing cancels `willCompleteAt` and freezes `remainingSeconds`. Re-computing remaining time from a persisted `willCompleteAt` after process restart is required (survive crashes/relaunch).
- When `remainingSeconds` reaches 0: session **completes**, an end-of-session event fires (notification/sound §6, stats record §8, external logging §9, blocker rules §7), and the engine advances per §4.4.
- A completed Hourglass may have a **title** and **tag**; breaks never do.

### 4.3 Commitment Mode [gated §13]

When enabled in settings: while an **Hourglass** is `running`, Stop, Skip, Previous, Next, and Restart cycle are all rejected (UI hides/disables them). The Hourglass must run to completion. Breaks remain fully controllable.

### 4.4 Session transitions on completion / skip

When a session ends (timer hits zero, or Skip):

1. Determine the next session: next slot in the cycle list; after the Long Break, wrap to cycle position 1 (`hourglass₁`).
2. If the ended session was an **Hourglass**:
   - If "Start Breaks Automatically" is ON → next break starts immediately (`running`, fresh duration).
   - Else → next break is `pending`.
3. If the ended session was a **break**:
   - If "Start Hourglasses Automatically" is ON → next Hourglass starts immediately.
   - Else → next Hourglass is `pending`.
4. Both auto-start settings default to OFF.

### 4.5 Custom title on the current Hourglass [gated §13]

- User may set a title on the current Hourglass only, not breaks.
- Empty title restores the default display name ("Hourglass").
- The title is saved with the completed session and appears in Statistics (§8.4).
- Setting a title on a break is rejected.
- Selecting Previous/Next does not clear an already-set title; a title set on a pending Hourglass persists for that session until changed or the cycle restarts.

### 4.6 Cycle progress

`cycleProgress` is 1-based over the *hourglass* count, not the session list: during `hourglass_k` it is `k`; during the Long Break after hourglass N it is `N`; during the Short Break after hourglass k it is `k`. The UI shows "your place in the cycle" as `Hourglass k of N`.

### 4.7 In-session duration change

Double-click or press-and-hold (long-press) on the time display opens the duration picker for the **current phase**. Changing the duration of a `pending` session replaces its remaining time; changing a `running`/`paused` session applies the new duration from now.

---

## 5. Settings

All settings are local, persisted (§10), and readable/writable via the API (§11). The core accepts 1–90 min.

### 5.1 Sessions

| Setting | Type | Default | Allowed |
|---|---|---|---|
| Hourglass Duration | minutes | 25 | 1–90 |
| Short Break Duration | minutes | 5 | 1–90 |
| Long Break Duration | minutes | 30 | 1–90 |
| Cycle (hourglasses per cycle) | int | 4 | 1–10 |
| Start Breaks Automatically | bool | false | ✓ |
| Start Hourglasses Automatically | bool | false | ✓ |

### 5.2 Notifications & sound

| Setting | Type | Default |
|---|---|---|
| Notifications enabled | bool | true |
| Hourglass Complete sound | pick | app default chime |
| Break Complete sound | pick | app default chime |
| Sound volume | 0–100 | 100 |
| Show Motivational Quotes | bool | false — shows a quote after each completed Hourglass |
| Metronome | bool | false — ticking sound during a running Hourglass; separate volume 0–100 |

### 5.3 Appearance

| Setting | Values |
|---|---|
| Appearance | `system` / `light` / `dark` |

### 5.4 Commitment Mode

bool, default false.

### 5.5 Launcher / desktop-shell behavior

| Setting | Default | Meaning |
|---|---|---|
| Launch at login | off | Auto-start the app process at user login |
| Show window at launch | on | vs. tray-only start |
| Reset cycle at launch | off | Each launch begins at cycle position 1, pending |
| Start timer at launch | off | An Hourglass starts running when the app opens |
| Fullscreen at start of break | off | Break surface takes the full screen during breaks |
| Hide window when timer starts | off | Main window closes when a session starts (tray still shows it) |
| Mini window | — | Compact always-visible timer, opened from the main window or bar |

### 5.6 Tray/menu-bar icon

| Setting | Values / default |
|---|---|
| Icon style | `default`, `classic`, `solid`, `circular`, `progressBar` |
| Show colored icon during break | bool — icon tint changes during breaks |
| Show session title in tray | bool |

### 5.7 Keyboard shortcuts

Local (app focused):

| Action | Default |
|---|---|
| Start or stop timer | Space |
| Close window | Esc |
| Open settings | Ctrl-, |
| Skip session | Ctrl-S |
| Open statistics | Ctrl-I |
| Quit | Ctrl-Q |

---

## 6. Notifications & quotes

- Fire a notification + sound when an Hourglass completes and when a break completes (separately configurable, §5.2).
- If "Show Motivational Quotes" is on, a quote is displayed after each completed session. Quote corpus: a built-in, dated, deterministic list — one per day. Must be offline-capable.

---

## 7. Blocking (app & web blocker)

Blocks distracting apps and websites **only while an Hourglass is running**. Not active during breaks, not when paused or pending, not when the timer is stopped.

- Two surfaces: an **app blocker** and a **web blocker** (URL/host filtering).
- **Allow mode**: only listed apps + sites usable during an Hourglass; everything else blocked.
- **Block mode**: listed apps/sites blocked; everything else allowed.
- **Matching rules**:
  - A keyword like `facebook` matches any URL containing that substring — no `www`/`http` needed.
  - Prefix `*` = exact URL only: `*https://www.facebook.com` blocks that URL but not `https://business.facebook.com`.
- Blocker activation is driven by timer state transitions: enabled on Hourglass→running, disabled on Hourglass→paused/break/complete.

**Spec requirement:** the engine emits `blockerEnabled(bool)` events; the platform adapter (`hourglass-blocker`) does the actual enforcement. The core never blocks anything itself.

---

## 8. Statistics

Records **completed** Hourglasses (and, optionally visible, incomplete ones).

### 8.1 Record schema (persisted, §10)

```json
{
  "id": "uuid",
  "phase": "hourglass",         // hourglass | shortBreak | longBreak ; stats primarily chart hourglasses
  "title": "Write spec",        // Hourglass sessions; "" if unnamed
  "tag": "Work",                // tag title at completion time; "" if untagged
  "startedAt": "2026-11-30T15:00:00Z",   // ISO 8601 UTC
  "endedAt":   "2026-11-30T15:25:00Z",
  "durationSeconds": 1500,      // completed length
  "completed": true
}
```

Incomplete sessions (started but skipped/restarted/stopped-then-reset) are recorded with `completed: false` so users can audit abandoned attempts; UI can show/hide them ("Show incomplete" toggle).

### 8.2 Charts

Two metrics × four periods: **Count** or **Time** (total focus minutes), over **Day**, **Week**, **Month**, **Year**. Chart shows completed Hourglasses.

### 8.3 Session list ("All Sessions")

- Open a session for details (all §8.1 fields).
- **Add a completed session manually** (backfill: pick date/time, duration, title, tag).
- **Delete a session**.
- Show or hide incomplete sessions.

### 8.4 Tag filtering

Filter charts and the session list by tag.

### 8.5 Streaks

A streak counts **days with at least one completed Hourglass**:

- Only days with ≥1 completed Hourglass increment the streak count.
- **Rest days keep the streak alive** — you don't lose it by skipping a day.
- You must complete at least one Hourglass **every three days** or the streak ends (`gapDays = lastFocusDay - previousFocusDay ≤ 3`, where days are local calendar days). Longest streak = max run under that rule over all history.

### 8.6 Export & reset

- **Export** completed Hourglasses as **CSV**, **plain text** (timesheet-style), or **ICS**. Exports are written to a user-chosen local path.
- **Reset Statistics** deletes all session history. Irreversible; requires confirmation.

---

## 9. External logging (Calendar / Health analogs)

- **Calendar export**: export an **ICS file** (`VEVENT` per completed Hourglass, summary = session title or "Hourglass", start = `startedAt`, end = `endedAt`).
- **Session completion events**: emit a `sessionCompleted` event (§11.3) that any adapter can consume.

---

## 10. Persistence (local-only)

- Single local store: SQLite file (`hourglass.db`) at `$XDG_DATA_HOME/hourglass/hourglass.db`. No network, no telemetry.
- Contents:
  - Settings (§5) — one row/key-value set.
  - Tags (§13.1) — ordered.
  - Session records (§8.1).
  - Timer state snapshot: written on every transition; includes `willCompleteAt` so a relaunched process reconstructs the exact remaining time of a `running` session (§4.2).
- All local data is exportable in full (settings + tags + sessions) and resettable per §8.6.

---

## 11. Automation / local API

One command/query interface over local IPC (`dev.hourglass.Timer` on session D-Bus) plus CLI subcommands on `hourglass`:

### 11.1 Commands (mutating; each returns the same JSON as `status`)

| Command | Args | Notes |
|---|---|---|
| `start` | — | Start or resume |
| `pause` | — | (`stop` alias) |
| `toggle` | — | Start/resume if pending/paused, pause if running |
| `skip` | — | Skip current session |
| `previous` | — | §4.1 semantics |
| `next` | — | §4.1 semantics |
| `reset` | — | Restart cycle |
| `session` | `--title <text>` `--tag <name>` | set title/tag; empty clears |
| `duration` | `<minutes>` `--phase hourglass\|shortBreak\|longBreak` | default phase = current |

### 11.2 Queries

| Query | Returns |
|---|---|
| `status` | JSON per §3.3 (`willCompleteAt` only when running) |
| `tags` | tag titles as JSON, display order |

Plus read access to settings/durations:
`get-phase`, `get-time` (remaining as `m:ss`), `get-title`, `get-tag`, `get-all-tags`, `get-state`, `get-duration <phase>`, `get-timer-status`, `today-stats`, `quote`, `settings`.

### 11.3 Event stream

Emitted by the core on every transition:

```
sessionStarted(phase, title, tag, willCompleteAt, cycleProgress)
sessionPaused(phase, remainingSeconds)
sessionResumed(...)
sessionCompleted(record, cycleProgress)
sessionSkipped(phase, record)
sessionRestarted(record)
cycleReset()
phaseChanged(phase)
blockerEnabled(enabled)
```

### 11.4 CLI

The `hourglass` command wraps the IPC interface, subcommands as §11.1–11.2, automatically starting `hourglass --background` if the daemon is not yet running. Mutating commands print the same JSON as `status`.

---

## 12. Surfaces (widgets and ambient displays)

| Surface | Content | Controls |
|---|---|---|
| Main window | Phase, remaining time, cycle progress dots, Start/Pause, Skip, Restart cycle, Previous/Next, title, tag picker | full |
| Mini window | Compact floating timer (`Hourglass Mini`) | Start/Pause, Skip, Expand |
| Tray icon | State, remaining time, session title, break tint | Start/Pause, Skip, Restart, Open, Mini, Stats, Quit |
| Noctalia bar widget | Phase glyph + `m:ss · k/N` | Click = Open, Right-click = Start/Pause, Middle-click = Mini |
| Noctalia desktop timer | Big countdown, phase, cycle position | Start/Pause, Skip |
| Noctalia desktop daily | Hourglasses today + focus time + streak + daily quote | none |

---

## 13. Feature-gate reference table

All features are unlocked by default in Hourglass.

### 13.1 Tags & Presets

- A session has **one tag or none**.
- Tag: `{ id, title, color, order, preset }`. Defaults shipped: **Work**, **Personal**, **Study** — editable and deletable.
- Manage: add, edit, reorder, delete. Deleting untags historical sessions (`tag: ""`).
- **Presets**: each tag may define its own Hourglass/Short/Long durations, cycle length, and both auto-start flags. Selecting that tag applies the preset immediately; deselecting restores the previous session settings.

---

## 14. Acceptance checklist

1. Default cycle: 25/5/30, 4 Hourglasses, no auto-start; after 4 Hourglasses → Long Break → wrap to pending Hourglass 1.
2. Pause keeps remaining time; resume continues; process restart mid-Hourglass reconstructs remaining time from `willCompleteAt`.
3. Skip from a Short Break starts the next Hourglass when "Start Hourglasses Automatically" is on; otherwise pending.
4. Restart cycle → pending Hourglass 1, not running; hidden at cycle start.
5. Previous at cycle start clamps; Previous mid-running restarts current session; both disabled under Commitment Mode; Commitment Mode locks a running Hourglass against pause/skip/reset.
6. `status` JSON matches §3.3 exactly; CLI mutating commands print it.
7. Blocker active iff an Hourglass is `running`; allow/block lists; `keyword` substring match; `*`-prefixed exact-URL match without subdomains.
8. Tags: preset applies durations+cycle+auto-start on select, restores on deselect; delete → sessions untagged.
9. Stats: charts count/time × day/week/month/year; manual add; delete; incomplete toggle; tag filter; CSV + text + ICS export; reset wipes history.
10. Streak: focus-days increment; gaps ≤3 days survive; longer gap resets; longest streak computed.
11. All data local; no network calls from the core.
12. Core runs headless: all §11 commands work with no UI attached.
