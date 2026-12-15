//! GTK4/libadwaita GUI adapter (§12 main window + surfaces). The engine lives
//! behind [`SharedApp`]; this module subscribes to [`AppUpdate`]s and drives
//! windows, tray, audio, and desktop notifications.

mod audio;
pub mod main_window;
pub mod mini_window;
mod notify;
pub mod settings_dialog;
pub mod stats_window;
mod tray;

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::app::{cleanup_runtime_files, unix_now, AppUpdate, SharedApp};
use hourglass_core::events::EngineEvent;
use hourglass_core::phase::{Phase, SessionState};
use hourglass_core::{CoreError, Engine};

pub struct Gui {
    pub state: SharedApp,
    pub main: Rc<main_window::MainWindow>,
    pub mini: Rc<mini_window::MiniWindow>,
}

/// Run a core command from the GUI: applies, persists, syncs blocker, and broadcasts.
pub fn run_cmd(
    state: &SharedApp,
    save_settings: bool,
    run: impl FnOnce(&mut Engine, i64) -> Result<Vec<EngineEvent>, CoreError>,
) {
    let mut app = state.lock().expect("app lock");
    if let Err(e) = app.execute(save_settings, run) {
        eprintln!("hourglass: {e}");
    }
}

pub static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
pub static HIDE_REQUESTED: AtomicBool = AtomicBool::new(false);
pub static TOGGLE_WINDOW_REQUESTED: AtomicBool = AtomicBool::new(false);
pub static MINI_REQUESTED: AtomicBool = AtomicBool::new(false);
pub static STATS_REQUESTED: AtomicBool = AtomicBool::new(false);
pub static SETTINGS_REQUESTED: AtomicBool = AtomicBool::new(false);
pub static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
pub static WINDOW_VISIBLE: AtomicBool = AtomicBool::new(false);
static ACTIVATED: AtomicBool = AtomicBool::new(false);
static ACTIVATION_TOKEN: Mutex<Option<String>> = Mutex::new(None);

/// Record an XDG activation token supplied by the system tray host so GTK can
/// raise the window on Wayland compositors.
pub fn set_activation_token(token: Option<String>) {
    if let Some(tok) = token {
        if !tok.is_empty() {
            if let Ok(mut slot) = ACTIVATION_TOKEN.lock() {
                *slot = Some(tok);
            }
        }
    }
}

fn apply_activation_token(win: &impl IsA<gtk::Window>) {
    if let Ok(mut slot) = ACTIVATION_TOKEN.lock() {
        if let Some(tok) = slot.take() {
            win.set_startup_id(&tok);
        }
    }
}

/// Convenience: current §3.3 status + UI flags under one lock acquisition.
pub struct Snapshot {
    pub phase: Phase,
    pub state: SessionState,
    pub remaining: u32,
    pub title: String,
    pub tag: String,
    pub cycle_progress: u32,
    pub cycle_length: u32,
    pub commitment_locked: bool,
    pub at_cycle_start: bool,
}

pub fn snapshot(state: &SharedApp) -> Snapshot {
    let app = state.lock().expect("app lock");
    let now = unix_now();
    Snapshot {
        phase: app.engine.phase(),
        state: app.engine.state(),
        remaining: app.engine.remaining(now),
        title: app.engine.title().to_string(),
        tag: app.engine.tag().to_string(),
        cycle_progress: app.engine.cycle_progress(),
        cycle_length: app.engine.settings().cycle_length,
        commitment_locked: app.engine.commitment_locked(),
        at_cycle_start: app.engine.at_cycle_start(),
    }
}

pub fn fmt_time(rem: u32) -> String {
    format!("{}:{:02}", rem / 60, rem % 60)
}

/// Flow-style segmented pill bar (e.g. `[ D | W | M | Y ]`): linked toggle
/// buttons, equal widths, inside a `.hg-segmented` container.
pub fn segmented(labels: &[&str]) -> (gtk::Box, Vec<gtk::ToggleButton>) {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("hg-segmented");
    bar.set_homogeneous(true);
    let mut buttons = Vec::new();
    let mut group: Option<gtk::ToggleButton> = None;
    for l in labels.iter().copied() {
        let b = match &group {
            Some(g) => gtk::ToggleButton::builder().label(l).group(g).build(),
            None => gtk::ToggleButton::builder().label(l).build(),
        };
        b.set_hexpand(true);
        group = Some(b.clone());
        bar.append(&b);
        buttons.push(b);
    }
    (bar, buttons)
}

fn nav_button(icon: &str, action: &str, active: bool) -> gtk::Button {
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(18);
    let b = gtk::Button::new();
    b.set_child(Some(&img));
    b.set_action_name(Some(action));
    if active {
        b.add_css_class("hg-nav-active");
    }
    b
}

/// Shared bottom navigation bar for the stats/settings views:
/// `[ stats | timer | settings ]`, the current view highlighted.
pub fn bottom_nav(active: &str) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    bar.set_halign(gtk::Align::Center);
    bar.add_css_class("hg-bottom-nav");
    bar.append(&nav_button("hourglass-stats-symbolic", "app.stats", active == "stats"));
    bar.append(&nav_button("hg-timer-nav-symbolic", "app.timer", active == "timer"));
    bar.append(&nav_button("hg-settings-nav-symbolic", "app.settings", active == "settings"));
    bar
}


pub fn load_css_and_icons() {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(include_str!("../../../../data/style.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let theme = gtk::IconTheme::for_display(&display);
        let repo_icons = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/icons");
        if repo_icons.exists() {
            theme.add_search_path(&repo_icons);
        }
    }
}

/// Map §5.3 appearance onto libadwaita color schemes.
fn apply_appearance(state: &SharedApp) {
    let scheme = {
        let app = state.lock().expect("app lock");
        match app.engine.settings().appearance {
            hourglass_core::settings::Appearance::System => adw::ColorScheme::Default,
            hourglass_core::settings::Appearance::Light => adw::ColorScheme::ForceLight,
            hourglass_core::settings::Appearance::Dark => adw::ColorScheme::ForceDark,
        }
    };
    let mgr = adw::StyleManager::default();
    if mgr.color_scheme() != scheme {
        mgr.set_color_scheme(scheme);
    }
}

pub fn run(
    state: SharedApp,
    events: Receiver<AppUpdate>,
    tray_events: Receiver<AppUpdate>,
    background: bool,
) -> ! {
    // Single-instance uniqueness is owned by `dev.hourglass.Timer` on D-Bus
    // before GTK starts; NON_UNIQUE avoids dual-bus-name startup races.
    let app = adw::Application::new(
        Some("dev.hourglass.Hourglass"),
        gio::ApplicationFlags::NON_UNIQUE,
    );

    // §5.7 local shortcuts: Space = start/stop, Esc = back/close, Ctrl-, = settings.
    app.set_accels_for_action("app.toggle", &["space"]);
    app.set_accels_for_action("app.back", &["Escape"]);
    app.set_accels_for_action("app.settings", &["<Primary>comma"]);
    app.set_accels_for_action("app.skip", &["<Primary>s"]);
    app.set_accels_for_action("app.stats", &["<Primary>i"]);
    app.set_accels_for_action("app.quit", &["<Primary>q"]);

    let rx = Arc::new(Mutex::new(events));
    let tray_rx = Arc::new(Mutex::new(Some(tray_events)));

    app.connect_activate(move |app: &adw::Application| {
        if ACTIVATED.swap(true, Ordering::SeqCst) {
            SHOW_REQUESTED.store(true, Ordering::SeqCst);
            return;
        }

        load_css_and_icons();
        apply_appearance(&state);

        // Keep the daemon + tray alive when windows are closed/hidden (§5.5).
        use gio::prelude::ApplicationExt;
        std::mem::forget(app.hold());

        let main = Rc::new(main_window::MainWindow::new(app, &state));
        let mini = Rc::new(mini_window::MiniWindow::new(app, &state));
        let gui = Rc::new(Gui { state: state.clone(), main, mini });

        fn make_action(
            name: &'static str,
            gui: &Rc<Gui>,
            app: &adw::Application,
        ) -> gio::SimpleAction {
            let gui = gui.clone();
            let app = app.clone();
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(move |_, _| on_action(name, &gui, &app));
            action
        }
        for name in [
            "toggle", "skip", "previous", "next", "reset", "settings", "tags", "stats", "mini",
            "timer", "back", "hide-window",
        ] {
            app.add_action(&make_action(name, &gui, app));
        }
        let tray_ctrl: Option<tray::TrayController> = tray_rx
            .lock()
            .expect("tray rx")
            .take()
            .map(|trx| tray::spawn(state.clone(), trx));

        // Keep tray menu's Show/Hide label synced with main window visibility.
        {
            let tray_c = tray_ctrl.clone();
            gui.main.window().connect_visible_notify(move |w| {
                WINDOW_VISIBLE.store(w.is_visible(), Ordering::SeqCst);
                if let Some(t) = &tray_c {
                    t.refresh();
                }
            });
        }

        let quit = gio::SimpleAction::new("quit", None);
        {
            let app_c = app.clone();
            let tray_c = tray_ctrl.clone();
            quit.connect_activate(move |_, _| {
                if let Some(t) = &tray_c {
                    t.shutdown();
                }
                cleanup_runtime_files();
                app_c.quit();
            });
        }
        app.add_action(&quit);

        // Countdown tick refresh (250 ms keeps display crisp across second boundaries).
        {
            let gui = gui.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
                gui.main.refresh(&gui.state);
                gui.mini.refresh(&gui.state);
                apply_appearance(&gui.state);
                glib::ControlFlow::Continue
            });
        }

        // §11.3 event + IPC + tray request pump.
        let rx = rx.clone();
        {
            let gui = gui.clone();
            let app_c = app.clone();
            let tray_c = tray_ctrl.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                if QUIT_REQUESTED.swap(false, Ordering::SeqCst) {
                    if let Some(t) = &tray_c {
                        t.shutdown();
                    }
                    cleanup_runtime_files();
                    app_c.quit();
                    return glib::ControlFlow::Break;
                }
                if TOGGLE_WINDOW_REQUESTED.swap(false, Ordering::SeqCst) {
                    if gui.main.window().is_visible() {
                        gui.main.hide();
                    } else {
                        apply_activation_token(&gui.main.window());
                        gui.main.present();
                    }
                }
                if SHOW_REQUESTED.swap(false, Ordering::SeqCst) {
                    apply_activation_token(&gui.main.window());
                    gui.main.present();
                }
                if HIDE_REQUESTED.swap(false, Ordering::SeqCst) {
                    gui.main.hide();
                }
                if MINI_REQUESTED.swap(false, Ordering::SeqCst) {
                    apply_activation_token(&gui.mini.window());
                    gui.mini.present();
                }
                if STATS_REQUESTED.swap(false, Ordering::SeqCst) {
                    apply_activation_token(&gui.main.window());
                    gui.main.show_view("stats", &gui.state);
                }
                if SETTINGS_REQUESTED.swap(false, Ordering::SeqCst) {
                    apply_activation_token(&gui.main.window());
                    gui.main.show_view("settings", &gui.state);
                }
                loop {
                    let item = match rx.lock().expect("event rx").try_recv() {
                        Ok(u) => u,
                        Err(_) => break,
                    };
                    match item {
                        AppUpdate::Event(ev) => handle_event(&ev, &gui),
                        AppUpdate::StateChanged => {
                            gui.main.refresh(&gui.state);
                            gui.mini.refresh(&gui.state);
                            apply_appearance(&gui.state);
                        }
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        audio::start_metronome(state.clone());
        gui.main.refresh(&state);
        gui.mini.refresh(&state);

        let show_at_launch = state
            .lock()
            .map(|a| a.engine.settings().launcher.show_window_at_launch)
            .unwrap_or(true);
        if !background && show_at_launch {
            gui.main.present();
        }
    });

    use gio::prelude::ApplicationExtManual;
    app.run_with_args::<&str>(&[]);
    cleanup_runtime_files();
    std::process::exit(0);
}

fn on_action(name: &str, gui: &Rc<Gui>, _app: &adw::Application) {
    let state = &gui.state;
    match name {
        "toggle" => {
            let running = snapshot(state).state == SessionState::Running;
            run_cmd(state, false, move |e, now| if running { e.pause(now) } else { e.start(now) });
        }
        "skip" => run_cmd(state, false, |e, now| e.skip(now)),
        "previous" => run_cmd(state, false, |e, now| e.previous(now)),
        "next" => run_cmd(state, false, |e, now| e.next(now)),
        "reset" => run_cmd(state, false, |e, now| e.reset(now)),
        "settings" => gui.main.show_view("settings", state),
        "tags" => gui.main.show_settings("tags", state),
        "stats" => gui.main.show_view("stats", state),
        "timer" => gui.main.show_view("timer", state),
        "back" => gui.main.back_or_hide(),
        "hide-window" => gui.main.hide(),
        "mini" => gui.mini.present(),
        _ => {}
    }
}

fn handle_event(ev: &EngineEvent, gui: &Gui) {
    gui.main.refresh(&gui.state);
    gui.mini.refresh(&gui.state);
    // Record-affecting transitions refresh an on-screen statistics view.
    gui.main.refresh_stats_if_visible(&gui.state);

    match ev {
        EngineEvent::SessionStarted { phase, .. } => {
            let (hide_on_start, fullscreen_break) = {
                let app = gui.state.lock().expect("app lock");
                let l = &app.engine.settings().launcher;
                (l.hide_window_on_start, l.fullscreen_break)
            };
            if *phase == Phase::Hourglass && hide_on_start {
                gui.main.hide();
            } else if phase.is_break() && fullscreen_break {
                gui.main.present();
                gui.main.window().fullscreen();
            }
        }
        EngineEvent::PhaseChanged { phase } => {
            if *phase == Phase::Hourglass && gui.main.window().is_fullscreen() {
                gui.main.window().unfullscreen();
            }
        }
        EngineEvent::CycleReset => {
            if gui.main.window().is_fullscreen() {
                gui.main.window().unfullscreen();
            }
        }
        EngineEvent::SessionCompleted { record, .. } => {
            if gui.main.window().is_fullscreen() && record.phase.is_break() {
                gui.main.window().unfullscreen();
            }
            let (settings, quote, title) = {
                let app = gui.state.lock().expect("app lock");
                let s = app.engine.settings().clone();
                let q = app.quote();
                let title = if record.title.is_empty() {
                    record.phase.human().to_string()
                } else {
                    record.title.clone()
                };
                (s, q, title)
            };
            audio::play_completion(&settings, record.phase);
            if settings.notifications_enabled {
                notify::completed(gui.state.clone(), &settings, &title, record.phase, &quote);
            }
        }
        _ => {}
    }
}
