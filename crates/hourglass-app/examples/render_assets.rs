//! Offscreen GTK4 asset renderer: captures pixel-accurate black-on-white and
//! white-on-black PNG renders of every Hourglass window/view into `assets/`.
//!
//! Run detached under Broadway so no windows appear on the live desktop and
//! the live daemon/DB is untouched:
//!   gtk4-broadwayd :47 &
//!   GDK_BACKEND=broadway BROADWAY_DISPLAY=:47 cargo run -p hourglass-app --example render_assets

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::{gdk, gio, glib, gsk};
use hourglass_app::app::{tz_offset, unix_now, App, SharedApp};
use hourglass_app::gui::main_window::MainWindow;
use hourglass_app::gui::mini_window::MiniWindow;
use hourglass_app::gui::load_css_and_icons;
use hourglass_core::phase::{Phase, SessionState};
use hourglass_core::stats::SessionRecord;
use hourglass_core::tags::{Preset, Tag};
use uuid::Uuid;

const SCALE: f32 = 2.0;

fn monochrome_css(dark: bool) -> &'static str {
    if dark {
        r#"
@define-color accent_color #ffffff;
@define-color accent_bg_color #ffffff;
@define-color accent_fg_color #000000;
@define-color window_bg_color #000000;
@define-color window_fg_color #ffffff;
@define-color view_bg_color #000000;
@define-color view_fg_color #ffffff;
@define-color headerbar_bg_color #000000;
@define-color headerbar_fg_color #ffffff;
@define-color popover_bg_color #111111;
@define-color popover_fg_color #ffffff;
@define-color card_bg_color #111111;
@define-color card_fg_color #ffffff;
@define-color dialog_bg_color #000000;
@define-color dialog_fg_color #ffffff;

:root {
  --accent-color: #ffffff;
  --accent-bg-color: #ffffff;
  --accent-fg-color: #000000;
  --window-bg-color: #000000;
  --window-fg-color: #ffffff;
  --view-bg-color: #000000;
  --view-fg-color: #ffffff;
  --headerbar-bg-color: #000000;
  --headerbar-fg-color: #ffffff;
  --popover-bg-color: #111111;
  --popover-fg-color: #ffffff;
  --card-bg-color: #111111;
  --card-fg-color: #ffffff;
  --dialog-bg-color: #000000;
  --dialog-fg-color: #ffffff;
}
"#
    } else {
        r#"
@define-color accent_color #000000;
@define-color accent_bg_color #000000;
@define-color accent_fg_color #ffffff;
@define-color window_bg_color #ffffff;
@define-color window_fg_color #000000;
@define-color view_bg_color #ffffff;
@define-color view_fg_color #000000;
@define-color headerbar_bg_color #ffffff;
@define-color headerbar_fg_color #000000;
@define-color popover_bg_color #f2f2f2;
@define-color popover_fg_color #000000;
@define-color card_bg_color #f3f3f3;
@define-color card_fg_color #000000;
@define-color dialog_bg_color #ffffff;
@define-color dialog_fg_color #000000;

:root {
  --accent-color: #000000;
  --accent-bg-color: #000000;
  --accent-fg-color: #ffffff;
  --window-bg-color: #ffffff;
  --window-fg-color: #000000;
  --view-bg-color: #ffffff;
  --view-fg-color: #000000;
  --headerbar-bg-color: #ffffff;
  --headerbar-fg-color: #000000;
  --popover-bg-color: #f2f2f2;
  --popover-fg-color: #000000;
  --card-bg-color: #f3f3f3;
  --card-fg-color: #000000;
  --dialog-bg-color: #ffffff;
  --dialog-fg-color: #000000;
}
"#
    }
}

fn seed_sample_data(state: &SharedApp) {
    let app = state.lock().expect("app lock");
    let now = unix_now();
    let tz = tz_offset();
    let local_midnight = ((now + tz).div_euclid(86_400)) * 86_400 - tz;

    if let Ok(existing) = app.store.tags() {
        for t in existing {
            let _ = app.store.delete_tag(&t.id.to_string());
        }
    }
    let tags = [
        (
            "Code",
            Some(Preset {
                hourglass_minutes: 25,
                short_break_minutes: 5,
                long_break_minutes: 15,
                cycle_length: 4,
                auto_start_breaks: false,
                auto_start_hourglasses: false,
            }),
        ),
        (
            "Deep Work",
            Some(Preset {
                hourglass_minutes: 50,
                short_break_minutes: 10,
                long_break_minutes: 20,
                cycle_length: 3,
                auto_start_breaks: true,
                auto_start_hourglasses: false,
            }),
        ),
        ("Reading", None),
    ];
    for (idx, (name, preset)) in tags.into_iter().enumerate() {
        let _ = app.store.insert_tag(&Tag {
            id: Uuid::new_v4(),
            title: name.to_string(),
            color: "#808080".to_string(),
            order: idx as i64,
            preset,
        });
    }

    let samples: &[(i64, i64, u32, Phase, &str, &str)] = &[
        // Today
        (0, 9 * 3600, 1500, Phase::Hourglass, "API Refactor", "Code"),
        (0, 9 * 3600 + 1600, 300, Phase::ShortBreak, "", ""),
        (0, 10 * 3600 + 300, 1500, Phase::Hourglass, "API Refactor", "Code"),
        (0, 11 * 3600 + 600, 1500, Phase::Hourglass, "Design Review", "Deep Work"),
        (0, 11 * 3600 + 2200, 300, Phase::ShortBreak, "", ""),
        (0, 13 * 3600 + 900, 1500, Phase::Hourglass, "Core Engine Tests", "Code"),
        (0, 14 * 3600 + 1200, 1500, Phase::Hourglass, "Architecture Notes", "Reading"),
        // Earlier this week & month
        (1, 10 * 3600, 1500, Phase::Hourglass, "UI Polish", "Code"),
        (1, 11 * 3600, 1500, Phase::Hourglass, "UI Polish", "Code"),
        (1, 14 * 3600, 1500, Phase::Hourglass, "Spec Audit", "Deep Work"),
        (2, 9 * 3600, 1500, Phase::Hourglass, "SQLite Schema", "Code"),
        (2, 10 * 3600, 1500, Phase::Hourglass, "SQLite Schema", "Code"),
        (2, 15 * 3600, 1500, Phase::Hourglass, "Reading Notes", "Reading"),
        (2, 16 * 3600, 1500, Phase::Hourglass, "Code Review", "Code"),
        (3, 10 * 3600, 1500, Phase::Hourglass, "Wayland IPC", "Code"),
        (3, 13 * 3600, 1500, Phase::Hourglass, "D-Bus Signals", "Code"),
        (4, 9 * 3600, 1500, Phase::Hourglass, "Focus Sprint", "Deep Work"),
        (5, 11 * 3600, 1500, Phase::Hourglass, "Refactor", "Code"),
        (5, 14 * 3600, 1500, Phase::Hourglass, "Refactor", "Code"),
        (5, 16 * 3600, 1500, Phase::Hourglass, "Docs", "Reading"),
        // Earlier in the month & year
        (8, 10 * 3600, 1500, Phase::Hourglass, "Sprint Planning", "Deep Work"),
        (9, 11 * 3600, 1500, Phase::Hourglass, "Audio Synth", "Code"),
        (10, 14 * 3600, 1500, Phase::Hourglass, "Blocker Daemon", "Code"),
        (12, 10 * 3600, 1500, Phase::Hourglass, "Tray Integration", "Code"),
        (15, 9 * 3600, 1500, Phase::Hourglass, "Research", "Reading"),
        (18, 11 * 3600, 1500, Phase::Hourglass, "Prototype", "Code"),
        (22, 10 * 3600, 1500, Phase::Hourglass, "Prototype", "Code"),
        (35, 10 * 3600, 1500, Phase::Hourglass, "Kickoff", "Deep Work"),
        (40, 11 * 3600, 1500, Phase::Hourglass, "Kickoff", "Deep Work"),
        (65, 10 * 3600, 1500, Phase::Hourglass, "Design Study", "Reading"),
        (95, 14 * 3600, 1500, Phase::Hourglass, "Architecture", "Deep Work"),
    ];

    for (days_ago, tod, dur, phase, title, tag) in samples {
        let start = local_midnight - days_ago * 86_400 + tod;
        let rec = SessionRecord {
            id: Uuid::new_v4(),
            phase: *phase,
            title: (*title).to_string(),
            tag: (*tag).to_string(),
            started_at: start,
            ended_at: start + i64::from(*dur),
            duration_seconds: *dur,
            completed: true,
        };
        let _ = app.store.insert_session(&rec);
    }
}

fn try_capture(
    win: &impl IsA<gtk::Window>,
    paintable: &gtk::WidgetPaintable,
    path: &std::path::Path,
) -> bool {
    let w_ref = win.as_ref();
    let w = w_ref.width();
    let h = w_ref.height();
    if w <= 1 || h <= 1 || !w_ref.is_visible() {
        return false;
    }

    let snap = gtk::Snapshot::new();
    snap.scale(SCALE, SCALE);
    paintable.snapshot(&snap, f64::from(w), f64::from(h));

    let Some(node) = snap.to_node() else {
        return false;
    };

    let renderer = gsk::CairoRenderer::new();
    if let Err(e) = renderer.realize(None::<&gdk::Surface>) {
        eprintln!("warning: renderer realize failed: {e}");
        return false;
    }
    let bounds = gtk::graphene::Rect::new(0.0, 0.0, w as f32 * SCALE, h as f32 * SCALE);
    let texture = renderer.render_texture(&node, Some(&bounds));
    renderer.unrealize();

    if let Err(e) = texture.save_to_png(path) {
        eprintln!("error saving {}: {e}", path.display());
        false
    } else {
        println!("saved {} ({}x{})", path.display(), w * SCALE as i32, h * SCALE as i32);
        true
    }
}

fn apply_theme(provider: &gtk::CssProvider, dark: bool) {
    adw::StyleManager::default().set_color_scheme(if dark {
        adw::ColorScheme::ForceDark
    } else {
        adw::ColorScheme::ForceLight
    });
    provider.load_from_data(monochrome_css(dark));
}

fn prepare_step(
    idx: usize,
    dark: bool,
    tp: &gtk::CssProvider,
    main: &MainWindow,
    mini: &MiniWindow,
    state: &SharedApp,
) {
    apply_theme(tp, dark);

    // Clear any leftover tag/title from previous timer captures without writing session rows.
    {
        let mut a = state.lock().expect("app lock");
        let now = unix_now();
        let _ = a.engine.reset(now);
        let _ = a.engine.set_tag("");
        let _ = a.engine.set_title("");
    }

    match idx {
        0 => {
            // Pending Hourglass 1 (25:00)
            mini.window().set_visible(false);
            main.show_view("timer", state);
            main.refresh(state);
        }
        1 => {
            // Running Hourglass with title + tag (~18:42 remaining)
            {
                let mut a = state.lock().expect("app lock");
                let _ = a.engine.set_tag("Code");
                let _ = a.engine.set_title("Deep Work");
                let t0 = unix_now() - (6 * 60 + 18);
                let _ = a.engine.start(t0);
            }
            mini.window().set_visible(false);
            main.show_view("timer", state);
            main.refresh(state);
        }
        2 => {
            // Running Short Break (~04:48 remaining)
            {
                let mut a = state.lock().expect("app lock");
                let now = unix_now();
                let _ = a.engine.start(now - 2000);
                let _ = a.engine.skip(now - 12);
                if a.engine.state() != SessionState::Running {
                    let _ = a.engine.start(now - 12);
                }
            }
            mini.window().set_visible(false);
            main.show_view("timer", state);
            main.refresh(state);
        }
        3 => {
            // Mini pill (18:42)
            {
                let mut a = state.lock().expect("app lock");
                let t0 = unix_now() - (6 * 60 + 18);
                let _ = a.engine.start(t0);
            }
            main.hide();
            mini.present();
            mini.refresh(state);
        }
        4..=7 => {
            mini.window().set_visible(false);
            main.show_stats_period(idx - 4, state);
        }
        8 => {
            mini.window().set_visible(false);
            main.show_settings("timer", state);
        }
        9 => {
            mini.window().set_visible(false);
            main.show_settings("tags", state);
        }
        10 => {
            mini.window().set_visible(false);
            main.show_settings("alerts", state);
        }
        11 => {
            mini.window().set_visible(false);
            main.show_settings("more", state);
        }
        _ => unreachable!(),
    }
}

fn main() {
    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets"));
    std::fs::create_dir_all(&out_dir).expect("create assets dir");

    let temp_dir = std::env::temp_dir().join(format!("hourglass-assets-{}", std::process::id()));
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");
    let db_path = temp_dir.join("render.db");

    let mut app_state = App::open(Some(&db_path)).expect("open temp app");
    let _rx = app_state.subscribe();
    let state: SharedApp = Arc::new(Mutex::new(app_state));
    seed_sample_data(&state);

    let gtk_app = adw::Application::new(
        Some("dev.hourglass.HourglassAssetRenderer"),
        gio::ApplicationFlags::NON_UNIQUE,
    );

    let out_dir_c = out_dir.clone();
    let state_c = state.clone();
    let temp_dir_c = temp_dir.clone();

    gtk_app.connect_activate(move |app: &adw::Application| {
        if let Some(s) = gtk::Settings::default() {
            s.set_gtk_enable_animations(false);
        }

        load_css_and_icons();

        let theme_provider = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &theme_provider,
                gtk::STYLE_PROVIDER_PRIORITY_USER + 100,
            );
        }

        let main = Rc::new(MainWindow::new(app, &state_c));
        let mini = Rc::new(MiniWindow::new(app, &state_c));
        let main_paintable = gtk::WidgetPaintable::new(Some(&main.window()));
        let mini_paintable = gtk::WidgetPaintable::new(Some(&mini.window()));

        let main_painted = Rc::new(Cell::new(false));
        let mini_painted = Rc::new(Cell::new(false));
        {
            let f = main_painted.clone();
            main_paintable.connect_invalidate_contents(move |_| f.set(true));
        }
        {
            let f = mini_painted.clone();
            mini_paintable.connect_invalidate_contents(move |_| f.set(true));
        }

        let step = Rc::new(Cell::new(0usize));
        let wait_ticks = Rc::new(Cell::new(0u32));
        let total_steps = 24usize;

        prepare_step(0, false, &theme_provider, &main, &mini, &state_c);
        main.window().queue_draw();

        let main_c = main.clone();
        let mini_c = mini.clone();
        let state_loop = state_c.clone();
        let out_c = out_dir_c.clone();
        let tp = theme_provider.clone();
        let app_c = app.clone();
        let td = temp_dir_c.clone();

        glib::timeout_add_local(std::time::Duration::from_millis(60), move || {
            let cur = step.get();
            if cur >= total_steps {
                let _ = std::fs::remove_dir_all(&td);
                app_c.quit();
                return glib::ControlFlow::Break;
            }

            let dark = cur >= 12;
            let view_idx = cur % 12;
            let suffix = if dark { "dark" } else { "light" };
            let is_mini = view_idx == 3;
            let painted_flag = if is_mini { &mini_painted } else { &main_painted };

            let ticks = wait_ticks.get();
            if ticks < 2 || (!painted_flag.get() && ticks < 20) {
                wait_ticks.set(ticks + 1);
                if is_mini {
                    mini_c.window().queue_draw();
                } else {
                    main_c.window().queue_draw();
                }
                return glib::ControlFlow::Continue;
            }

            let filename = match view_idx {
                0 => format!("timer-idle-{suffix}.png"),
                1 => format!("timer-running-{suffix}.png"),
                2 => format!("timer-break-{suffix}.png"),
                3 => format!("mini-{suffix}.png"),
                4 => format!("stats-day-{suffix}.png"),
                5 => format!("stats-week-{suffix}.png"),
                6 => format!("stats-month-{suffix}.png"),
                7 => format!("stats-year-{suffix}.png"),
                8 => format!("settings-timer-{suffix}.png"),
                9 => format!("settings-tags-{suffix}.png"),
                10 => format!("settings-alerts-{suffix}.png"),
                11 => format!("settings-more-{suffix}.png"),
                _ => unreachable!(),
            };
            let path = out_c.join(&filename);
            let ok = if is_mini {
                try_capture(&mini_c.window(), &mini_paintable, &path)
            } else {
                try_capture(&main_c.window(), &main_paintable, &path)
            };

            if !ok && ticks < 20 {
                wait_ticks.set(ticks + 1);
                return glib::ControlFlow::Continue;
            }
            if !ok {
                eprintln!("FAILED to capture {filename}");
            }

            let next = cur + 1;
            step.set(next);
            wait_ticks.set(0);
            main_painted.set(false);
            mini_painted.set(false);

            if next < total_steps {
                let next_dark = next >= 12;
                let next_idx = next % 12;
                prepare_step(next_idx, next_dark, &tp, &main_c, &mini_c, &state_loop);
                if next_idx == 3 {
                    mini_c.window().queue_draw();
                } else {
                    main_c.window().queue_draw();
                }
            }

            glib::ControlFlow::Continue
        });
    });

    gtk_app.run_with_args::<&str>(&[]);
}
