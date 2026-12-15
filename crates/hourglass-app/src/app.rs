//! The daemon state: owns the engine, persists on every transition (§10),
//! writes the widget status file, syncs the web blocker helper (§7), and
//! broadcasts updates to D-Bus, GUI, and tray adapters.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hourglass_core::events::EngineEvent;
use hourglass_core::phase::{Phase, SessionState};
use hourglass_core::settings::Settings;
use hourglass_core::stats::SessionRecord;
use hourglass_core::time::local_day;
pub use hourglass_core::{CoreError, Engine};
use hourglass_store::Store;
use serde_json::{json, Value};

pub const DBUS_NAME: &str = "dev.hourglass.Timer";
pub const DBUS_PATH: &str = "/dev/hourglass/Timer";

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("store: {0}")]
    Store(#[from] hourglass_store::StoreError),
    #[error("core: {0}")]
    Core(#[from] hourglass_core::CoreError),
}

#[derive(Debug, Clone)]
pub enum AppUpdate {
    Event(EngineEvent),
    StateChanged,
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before 1970")
        .as_secs() as i64
}

/// UTC offset (seconds east) of the local timezone.
pub fn tz_offset() -> i64 {
    i64::from(jiff::Zoned::now().offset().seconds())
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("hourglass")
}

pub fn runtime_status_path() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|d| PathBuf::from(d).join("hourglass").join("status.json"))
}

pub fn cleanup_runtime_files() {
    if let Some(path) = runtime_status_path() {
        let _ = std::fs::remove_file(path);
    }
    crate::blocker_client::clear_best_effort();
}

/// §5.5: Launch at login writes or removes the XDG autostart entry.
pub fn write_autostart(enabled: bool, show_window: bool) {
    let Some(dir) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    else {
        return;
    };
    let dir = dir.join("autostart");
    let file = dir.join("dev.hourglass.Hourglass.desktop");
    if enabled {
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_else(|| "hourglass".to_string());
        let exec_line = if show_window { exe } else { format!("{exe} --background") };
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(
            &file,
            format!(
                "[Desktop Entry]\nType=Application\nName=Hourglass\nComment=Local-only Pomodoro focus timer\nExec={exec_line}\nIcon=hourglass\nStartupWMClass=dev.hourglass.Hourglass\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
            ),
        );
    } else {
        let _ = std::fs::remove_file(&file);
    }
}

/// The whole daemon state behind one lock.
pub struct App {
    pub engine: Engine,
    pub store: Store,
    status_path: Option<PathBuf>,
    pub tz: i64,
    /// Pre-preset settings backup (§13.1), restored when deselecting a preset tag.
    preset_backup: Option<Settings>,
    /// Whether we currently have active rules applied in `hourglass-blocker`.
    blocker_applied: bool,
    /// Subscribers receiving [`AppUpdate`]s (D-Bus signal pump, GUI, tray).
    subscribers: Vec<std::sync::mpsc::Sender<AppUpdate>>,
}

impl App {
    pub fn open(db_path: Option<&Path>) -> Result<Self, AppError> {
        let db = db_path.map(PathBuf::from).unwrap_or_else(|| data_dir().join("hourglass.db"));
        let store = Store::open(&db)?;
        let settings = store.load_settings()?;
        let now = unix_now();
        let engine = match store.load_snapshot()? {
            Some(snap) => {
                let mut e = Engine::restore(settings, snap, now)?;
                if e.settings().launcher.reset_cycle_at_launch && e.state() != SessionState::Running {
                    let _ = e.reset(now);
                }
                if e.settings().launcher.start_timer_at_launch && e.state() == SessionState::Pending {
                    let _ = e.start(now);
                }
                e
            }
            None => {
                let mut e = Engine::new(settings)?;
                if e.settings().launcher.start_timer_at_launch {
                    e.start(now)?;
                }
                e
            }
        };
        let mut app = Self {
            engine,
            store,
            status_path: if db_path.is_some() { None } else { runtime_status_path() },
            tz: tz_offset(),
            preset_backup: None,
            blocker_applied: false,
            subscribers: Vec::new(),
        };
        app.sync_blocker();
        Ok(app)
    }

    pub fn subscribe(&mut self) -> std::sync::mpsc::Receiver<AppUpdate> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.subscribers.push(tx);
        rx
    }

    pub fn preset_active(&self) -> bool {
        self.preset_backup.is_some()
    }

    fn sync_blocker(&mut self) {
        let running_hourglass =
            self.engine.phase() == Phase::Hourglass && self.engine.state() == SessionState::Running;
        self.blocker_applied = crate::blocker_client::sync(
            running_hourglass,
            &self.engine.settings().blocker,
            self.blocker_applied,
        );
    }

    /// Persist snapshot + refresh the status file (§10: on every transition).
    pub fn persist(&mut self) {
        if let Err(e) = self.store.save_snapshot(&self.engine.snapshot()) {
            eprintln!("hourglass: snapshot save failed: {e}");
        }
        self.write_status();
    }

    /// Pure §3.3 status JSON (for CLI and D-Bus `status` contract).
    pub fn status_dto_json(&self) -> String {
        serde_json::to_string(&self.engine.status(unix_now())).expect("status serializes")
    }

    /// Extended status JSON for the runtime status file (`status.json`):
    /// §3.3 fields plus `willCompleteAtUnix` and `pid` for drift-free liveness-checked widgets.
    pub fn runtime_status_value(&self) -> Value {
        let now = unix_now();
        let mut v = serde_json::to_value(self.engine.status(now)).expect("status serializes");
        if self.engine.state() == SessionState::Running {
            if let Some(wca) = self.engine.will_complete_at() {
                v["willCompleteAtUnix"] = json!(wca);
            }
        }
        v["pid"] = json!(std::process::id());
        v
    }

    pub fn write_status(&self) {
        let Some(path) = &self.status_path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let body = serde_json::to_string(&self.runtime_status_value()).expect("status serializes");
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, body).and_then(|_| std::fs::rename(&tmp, path)) {
            eprintln!("hourglass: status file write failed: {e}");
        }
    }

    fn broadcast(&mut self, events: &[EngineEvent]) {
        self.subscribers.retain(|tx| {
            for ev in events {
                if tx.send(AppUpdate::Event(ev.clone())).is_err() {
                    return false;
                }
            }
            tx.send(AppUpdate::StateChanged).is_ok()
        });
    }

    /// Persist session records from events, restore preset if tag cleared on
    /// transition, save snapshot + status file, sync blocker, and notify subscribers.
    pub fn commit_mutation(&mut self, events: &[EngineEvent], save_settings: bool) {
        for ev in events {
            let dto = match ev {
                EngineEvent::SessionCompleted { record, .. } => Some(record),
                EngineEvent::SessionSkipped { record: Some(record), .. } => Some(record),
                EngineEvent::SessionRestarted { record } => Some(record),
                _ => None,
            };
            if let Some(dto) = dto {
                if let Some(rec) = SessionRecord::from_dto(dto) {
                    if let Err(e) = self.store.insert_session(&rec) {
                        eprintln!("hourglass: session record failed: {e}");
                    }
                }
            }
        }

        // If a session completed/skipped/reset cleared the active tag while a
        // preset was active, restore the base settings (§13.1).
        if self.engine.tag().is_empty() {
            if let Some(backup) = self.preset_backup.take() {
                let _ = self.engine.set_settings(backup);
            }
        }

        if save_settings && self.preset_backup.is_none() {
            if let Err(e) = self.store.save_settings(self.engine.settings()) {
                eprintln!("hourglass: settings save failed: {e}");
            }
        }

        self.tz = tz_offset();
        self.persist();
        self.sync_blocker();
        self.broadcast(events);
    }

    /// Run a standard engine command and commit all side effects.
    pub fn execute<F>(&mut self, save_settings: bool, f: F) -> Result<Vec<EngineEvent>, CoreError>
    where
        F: FnOnce(&mut Engine, i64) -> Result<Vec<EngineEvent>, CoreError>,
    {
        let now = unix_now();
        let events = f(&mut self.engine, now)?;
        self.commit_mutation(&events, save_settings);
        Ok(events)
    }

    /// Apply tag selection + optional §13.1 tag preset (restoring base settings on deselect).
    pub fn select_tag(&mut self, tag_title: &str) -> Result<(), CoreError> {
        self.engine.set_tag(tag_title)?;
        if tag_title.is_empty() {
            if let Some(backup) = self.preset_backup.take() {
                self.engine.set_settings(backup)?;
            }
        } else if let Ok(tags) = self.store.tags() {
            if let Some(tag_obj) = tags.into_iter().find(|t| t.title == tag_title) {
                if tag_obj.preset.is_some() {
                    let base = self
                        .preset_backup
                        .clone()
                        .unwrap_or_else(|| self.engine.settings().clone());
                    let mut next = base.clone();
                    let _ = tag_obj.apply_preset(&mut next);
                    if next.validate().is_ok() {
                        self.preset_backup = Some(base);
                        self.engine.set_settings(next)?;
                    }
                } else if let Some(backup) = self.preset_backup.take() {
                    self.engine.set_settings(backup)?;
                }
            }
        }
        self.commit_mutation(&[], false);
        Ok(())
    }

    /// Update base settings from Settings UI or IPC, respecting active presets.
    pub fn update_settings(&mut self, settings: Settings) -> Result<(), CoreError> {
        settings.validate()?;
        self.preset_backup = None;
        write_autostart(settings.launcher.launch_at_login, settings.launcher.show_window_at_launch);
        self.engine.set_settings(settings)?;
        if let Err(e) = self.store.save_settings(self.engine.settings()) {
            eprintln!("hourglass: settings save failed: {e}");
        }
        self.commit_mutation(&[], false);
        Ok(())
    }

    /// Poll engine deadlines; commits only if completions occurred.
    pub fn poll(&mut self) {
        let events = self.engine.poll(unix_now());
        if !events.is_empty() {
            self.commit_mutation(&events, false);
        }
    }

    /// §12 Daily Statistics widget payload: hourglasses completed today, total
    /// focus seconds, and the current streak (§8.5) — all local-day based.
    pub fn today_stats(&self) -> Value {
        let now = unix_now();
        let tz = tz_offset();
        let today = local_day(now, tz);
        let day_start = today * 86_400 - tz;
        let sessions = self.store.sessions(false).unwrap_or_default();
        let today_sessions: Vec<&SessionRecord> = sessions
            .iter()
            .filter(|r| r.completed && r.is_hourglass() && r.started_at >= day_start)
            .collect();
        let seconds: u32 = today_sessions.iter().map(|r| r.duration_seconds).sum();
        let streak = hourglass_core::stats::streak(&sessions, tz, now);
        json!({
            "hourglasses": today_sessions.len(),
            "focusSeconds": seconds,
            "streak": streak.current,
            "longestStreak": streak.longest,
            "dayIndex": today,
        })
    }

    /// §6/§12 Daily Quote payload (deterministic corpus).
    pub fn quote(&self) -> Value {
        let day = local_day(unix_now(), tz_offset());
        let q = hourglass_core::quotes::quote_of_day(day);
        json!({ "text": q.text, "author": q.author, "dayIndex": day })
    }
}

pub type SharedApp = Arc<Mutex<App>>;
