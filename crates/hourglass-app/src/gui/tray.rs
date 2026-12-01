//! Tray icon (§5.6): StatusNotifierItem via `ksni` — surfaces in the system
//! tray (such as Noctalia's `tray` bar widget) and updates live on transitions
//! and countdown ticks.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use crate::app::{unix_now, AppUpdate, SharedApp};
use hourglass_core::phase::{Phase, SessionState};
use ksni::menu::StandardItem;
use ksni::{MenuItem, ToolTip, TrayMethods};

#[derive(Clone)]
struct TraySnapshot {
    phase: Phase,
    running: bool,
    paused: bool,
    remaining: u32,
    title: String,
    progress: u32,
    cycle: u32,
    colored_break_icon: bool,
    show_title_in_tray: bool,
    commitment_locked: bool,
}

struct Tray {
    state: SharedApp,
}

fn snapshot(state: &SharedApp) -> TraySnapshot {
    let app = state.lock().expect("app lock");
    let e = &app.engine;
    TraySnapshot {
        phase: e.phase(),
        running: e.state() == SessionState::Running,
        paused: e.state() == SessionState::Paused,
        remaining: e.remaining(unix_now()),
        title: e.title().to_string(),
        progress: e.cycle_progress(),
        cycle: e.settings().cycle_length,
        colored_break_icon: e.settings().tray.colored_break_icon,
        show_title_in_tray: e.settings().tray.show_title_in_tray,
        commitment_locked: e.commitment_locked(),
    }
}

fn item(
    label: &str,
    enabled: bool,
    activate: impl Fn(&SharedApp) + Send + 'static,
) -> MenuItem<Tray> {
    let activate: Box<dyn Fn(&mut Tray) + Send> = Box::new(move |t: &mut Tray| activate(&t.state));
    MenuItem::Standard(StandardItem {
        label: label.into(),
        enabled,
        activate,
        ..Default::default()
    })
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "dev.hourglass.Hourglass".into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        crate::gui::SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn title(&self) -> String {
        let s = snapshot(&self.state);
        let time = format!("{}:{:02}", s.remaining / 60, s.remaining % 60);
        if s.show_title_in_tray && !s.title.is_empty() {
            format!("{} · {time}", s.title)
        } else {
            time
        }
    }

    fn icon_name(&self) -> String {
        let s = snapshot(&self.state);
        if s.phase.is_break() && s.colored_break_icon {
            "hourglass-break".into()
        } else {
            "hourglass".into()
        }
    }

    fn tool_tip(&self) -> ToolTip {
        let s = snapshot(&self.state);
        let name = s.phase.human();
        let title = if s.title.is_empty() { name.to_string() } else { s.title.clone() };
        let state = if s.running {
            ""
        } else if s.paused {
            " (paused)"
        } else {
            " (pending)"
        };
        let rem = format!("{}:{:02}", s.remaining / 60, s.remaining % 60);
        ToolTip {
            title: format!("Hourglass — {title}{state} · {rem}"),
            description: format!("Hourglass {} of {}", s.progress, s.cycle),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let s = snapshot(&self.state);
        let toggle_label = if s.paused {
            "Resume"
        } else if s.running {
            "Pause"
        } else {
            "Start"
        };
        let skip_label = if s.phase == Phase::Hourglass { "Skip" } else { "Skip break" };
        vec![
            item(toggle_label, !s.commitment_locked, |state| {
                crate::gui::run_cmd(state, false, |e, now| {
                    if e.state() == SessionState::Running {
                        e.pause(now)
                    } else {
                        e.start(now)
                    }
                });
            }),
            item(skip_label, !s.commitment_locked, |state| {
                crate::gui::run_cmd(state, false, |e, now| e.skip(now));
            }),
            item("Restart cycle", !s.commitment_locked, |state| {
                crate::gui::run_cmd(state, false, |e, now| e.reset(now));
            }),
            MenuItem::Separator,
            item("Open Hourglass", true, |_state| {
                crate::gui::SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            }),
            item("Mini timer", true, |_state| {
                crate::gui::MINI_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            }),
            item("Statistics", true, |_state| {
                crate::gui::STATS_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            }),
            MenuItem::Separator,
            item("Quit", true, |_state| {
                crate::gui::QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            }),
        ]
    }
}

/// Spawn the tray service (§5.6) and keep its handle updated whenever engine
/// state changes or while the timer is actively counting down.
pub fn spawn(state: SharedApp, rx: Receiver<AppUpdate>) {
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || {
            let handle = match async_std::task::block_on(Tray { state: state.clone() }.spawn()) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("hourglass: tray unavailable: {e}");
                    return;
                }
            };
            loop {
                let running = state
                    .lock()
                    .map(|a| a.engine.state() == SessionState::Running)
                    .unwrap_or(false);
                if running {
                    let _ = rx.recv_timeout(Duration::from_secs(1));
                } else if rx.recv().is_err() {
                    break;
                }
                while rx.try_recv().is_ok() {}
                let h = handle.clone();
                async_std::task::block_on(async move {
                    let _ = h.update(|_| {}).await;
                });
            }
        })
        .expect("spawn tray thread");
}
