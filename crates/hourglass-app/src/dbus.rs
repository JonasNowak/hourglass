//! D-Bus IPC surface (§11): methods over `dev.hourglass.Timer`, plus the
//! §11.3 event stream and a `StatusChanged` push for widgets. All mutating
//! methods return the §3.3 status JSON, matching the CLI contract.

use zbus::fdo;
use zbus::interface;
use zbus::object_server::SignalEmitter;

use crate::app::{unix_now, App, SharedApp};
use hourglass_core::phase::{Phase, SessionState};
use hourglass_core::{CoreError, Engine, EngineEvent, Settings};

pub struct HourglassService {
    state: SharedApp,
}

fn core_err(e: CoreError) -> fdo::Error {
    fdo::Error::Failed(e.to_string())
}

fn parse_phase(s: &str) -> Result<Option<Phase>, fdo::Error> {
    if s.is_empty() {
        return Ok(None);
    }
    Phase::parse(s).map(Some).ok_or_else(|| fdo::Error::Failed(format!("unknown phase: {s}")))
}

impl HourglassService {
    pub fn new(state: SharedApp) -> Self {
        Self { state }
    }

    fn query<F, T>(&self, run: F) -> T
    where
        F: FnOnce(&App) -> T,
    {
        let app = self.state.lock().expect("app lock");
        run(&app)
    }

    /// Run an engine command, persist, and emit events + status; returns the
    /// status JSON (§11.1: mutating commands return `status`).
    async fn command<F>(&self, save_settings: bool, run: F) -> fdo::Result<String>
    where
        F: FnOnce(&mut Engine, i64) -> Result<Vec<EngineEvent>, CoreError>,
    {
        let mut app = self.state.lock().expect("app lock");
        app.execute(save_settings, run).map_err(core_err)?;
        Ok(app.status_dto_json())
    }
}

#[interface(name = "dev.hourglass.Timer")]
impl HourglassService {
    // §11.1 commands — each returns the status JSON.

    async fn start(&self) -> fdo::Result<String> {
        self.command(false, |e, now| e.start(now)).await
    }

    async fn pause(&self) -> fdo::Result<String> {
        self.command(false, |e, now| e.pause(now)).await
    }

    async fn toggle(&self) -> fdo::Result<String> {
        self.command(false, |e, now| {
            if e.state() == SessionState::Running {
                e.pause(now)
            } else {
                e.start(now)
            }
        })
        .await
    }

    /// §11.4 intent surface "Show Window": present the main window.
    async fn show(&self) -> fdo::Result<String> {
        crate::gui::SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(self.query(|app| app.status_dto_json()))
    }

    /// §11.4 intent surface "Hide Window": hide the main window.
    async fn hide(&self) -> fdo::Result<String> {
        crate::gui::HIDE_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(self.query(|app| app.status_dto_json()))
    }

    /// Present the mini timer window.
    async fn show_mini(&self) -> fdo::Result<String> {
        crate::gui::MINI_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(self.query(|app| app.status_dto_json()))
    }

    /// Present the statistics window.
    async fn show_stats(&self) -> fdo::Result<String> {
        crate::gui::STATS_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(self.query(|app| app.status_dto_json()))
    }

    async fn skip(&self) -> fdo::Result<String> {
        self.command(false, |e, now| e.skip(now)).await
    }

    async fn previous(&self) -> fdo::Result<String> {
        self.command(false, |e, now| e.previous(now)).await
    }

    async fn next(&self) -> fdo::Result<String> {
        self.command(false, |e, now| e.next(now)).await
    }

    /// §4.1 Restart cycle (API name: Reset).
    async fn reset(&self) -> fdo::Result<String> {
        self.command(false, |e, now| e.reset(now)).await
    }

    /// §4.5/§11.1: set the title on the current Hourglass; empty clears.
    async fn set_title(&self, title: &str) -> fdo::Result<String> {
        self.command(false, |e, _now| e.set_title(title)).await
    }

    /// §13.1/§11.1: set the tag on the current Hourglass (applying any preset); empty clears.
    async fn set_tag(&self, tag: &str) -> fdo::Result<String> {
        let mut app = self.state.lock().expect("app lock");
        app.select_tag(tag).map_err(core_err)?;
        Ok(app.status_dto_json())
    }

    /// §4.7/§11.1 `duration`: minutes for a phase; empty phase = current.
    async fn set_duration(&self, minutes: u32, phase: &str) -> fdo::Result<String> {
        let phase = parse_phase(phase)?;
        self.command(true, move |e, now| e.set_duration(minutes, phase, now)).await
    }

    /// Replace settings wholesale (§5, persisted §10).
    async fn set_settings(&self, json: &str) -> fdo::Result<String> {
        let settings: Settings =
            serde_json::from_str(json).map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let mut app = self.state.lock().expect("app lock");
        app.update_settings(settings).map_err(core_err)?;
        Ok(app.status_dto_json())
    }

    // §11.2 queries.

    async fn status(&self) -> fdo::Result<String> {
        Ok(self.query(|app| app.status_dto_json()))
    }

    async fn tags(&self) -> fdo::Result<String> {
        let titles = self
            .query(|app| app.store.tags())
            .map_err(|e: hourglass_store::StoreError| fdo::Error::Failed(e.to_string()))?;
        let titles: Vec<String> = titles.into_iter().map(|t| t.title).collect();
        Ok(serde_json::to_string(&titles).expect("serializes"))
    }

    async fn get_phase(&self) -> fdo::Result<String> {
        Ok(self.query(|app| app.engine.phase().human().to_string()))
    }

    async fn get_time(&self) -> fdo::Result<String> {
        // §11.2: remaining as m:ss.
        Ok(self.query(|app| {
            let rem = app.engine.remaining(unix_now());
            format!("{}:{:02}", rem / 60, rem % 60)
        }))
    }

    async fn get_title(&self) -> fdo::Result<String> {
        Ok(self.query(|app| app.engine.title().to_string()))
    }

    async fn get_tag(&self) -> fdo::Result<String> {
        Ok(self.query(|app| app.engine.tag().to_string()))
    }

    async fn get_all_tags(&self) -> fdo::Result<String> {
        self.tags().await
    }

    async fn get_state(&self) -> fdo::Result<String> {
        Ok(self.query(|app| {
            match app.engine.state() {
                SessionState::Pending => "Pending",
                SessionState::Running => "Running",
                SessionState::Paused => "Paused",
            }
            .to_string()
        }))
    }

    async fn get_duration(&self, phase: &str) -> fdo::Result<u32> {
        let phase = parse_phase(phase)?
            .ok_or_else(|| fdo::Error::Failed("phase required for get-duration".into()))?;
        Ok(self.query(move |app| app.engine.settings().minutes(phase)))
    }

    async fn get_timer_status(&self) -> fdo::Result<String> {
        self.status().await
    }

    async fn get_settings(&self) -> fdo::Result<String> {
        Ok(self.query(|app| {
            serde_json::to_string_pretty(app.engine.settings()).expect("settings serialize")
        }))
    }

    // Widget extensions (§12 surfaces derive from core data).

    async fn today_stats(&self) -> fdo::Result<String> {
        Ok(self.query(|app| serde_json::to_string(&app.today_stats()).expect("serializes")))
    }

    async fn quote_of_day(&self) -> fdo::Result<String> {
        Ok(self.query(|app| serde_json::to_string(&app.quote()).expect("serializes")))
    }

    // §11.3 event stream + status push.

    #[zbus(signal)]
    pub async fn event(ctxt: &SignalEmitter<'_>, name: &str, payload: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn status_changed(ctxt: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}
