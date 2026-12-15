//! Linux system tray adapter (§5.6, §12): StatusNotifierItem + D-Bus menu via
//! `ksni` (`org.kde.StatusNotifierItem` / `com.canonical.dbusmenu`).
//!
//! Shell-agnostic: surfaces in any freedesktop / KDE / Ayatana system tray
//! (Quickshell, KDE Plasma, GNOME AppIndicator, Waybar, XFCE, Swaybar, etc.)
//! without requiring any shell-specific plugin.

use std::f64::consts::PI;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::Duration;

use gtk::cairo::{Context, Format, ImageSurface, LineCap, LineJoin};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{Category, Icon, MenuItem, Status, ToolTip, TrayMethods};

use crate::app::{unix_now, AppUpdate, SharedApp};
use hourglass_core::phase::{Phase, SessionState};
use hourglass_core::settings::IconStyle;

/// Sizes exposed over SNI `IconPixmap` so hosts can pick the nearest crisp fit.
const ICON_SIZES: [i32; 2] = [24, 48];
/// Number of quantized progress steps so icons stay smooth without spamming D-Bus.
const PROGRESS_BUCKETS: u8 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayMsg {
    Refresh,
    Shutdown,
}

/// Handle returned to the GUI so window visibility changes and clean exits can
/// poke or shut down the tray service immediately.
#[derive(Clone)]
pub struct TrayController {
    tx: async_std::channel::Sender<TrayMsg>,
}

impl TrayController {
    pub fn refresh(&self) {
        let _ = self.tx.try_send(TrayMsg::Refresh);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.try_send(TrayMsg::Shutdown);
    }
}

#[derive(Clone)]
struct TraySnapshot {
    phase: Phase,
    state: SessionState,
    remaining: u32,
    total_seconds: u32,
    title: String,
    active_tag: String,
    tags: Vec<String>,
    progress: u32,
    cycle: u32,
    at_cycle_start: bool,
    icon_style: IconStyle,
    colored_break_icon: bool,
    show_title_in_tray: bool,
    commitment_locked: bool,
    today_hourglasses: u64,
    today_minutes: u64,
    streak: u64,
    window_visible: bool,
}

impl TraySnapshot {
    fn running(&self) -> bool {
        self.state == SessionState::Running
    }

    fn paused(&self) -> bool {
        self.state == SessionState::Paused
    }

    fn time_text(&self) -> String {
        format!("{}:{:02}", self.remaining / 60, self.remaining % 60)
    }

    fn progress_bucket(&self) -> u8 {
        if self.total_seconds == 0 {
            return PROGRESS_BUCKETS;
        }
        let frac = (f64::from(self.remaining) / f64::from(self.total_seconds)).clamp(0.0, 1.0);
        (frac * f64::from(PROGRESS_BUCKETS)).round() as u8
    }

    fn icon_key(&self) -> IconKey {
        IconKey {
            style: self.icon_style,
            phase_is_break: self.phase.is_break(),
            state: self.state,
            colored_break_icon: self.colored_break_icon,
            bucket: self.progress_bucket(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IconKey {
    style: IconStyle,
    phase_is_break: bool,
    state: SessionState,
    colored_break_icon: bool,
    bucket: u8,
}

struct Tray {
    state: SharedApp,
    icon_cache: Mutex<Option<(IconKey, Vec<Icon>)>>,
}

fn snapshot(state: &SharedApp) -> TraySnapshot {
    let app = state.lock().expect("app lock");
    let e = &app.engine;
    let now = unix_now();
    let phase = e.phase();
    let total_seconds = e.settings().minutes(phase) * 60;
    let tags = app
        .store
        .tags()
        .map(|list| list.into_iter().map(|t| t.title).collect())
        .unwrap_or_default();
    let today = app.today_stats();
    let today_hourglasses = today["hourglasses"].as_u64().unwrap_or(0);
    let today_minutes = today["focusSeconds"].as_u64().unwrap_or(0) / 60;
    let streak = today["streak"].as_u64().unwrap_or(0);

    TraySnapshot {
        phase,
        state: e.state(),
        remaining: e.remaining(now),
        total_seconds,
        title: e.title().to_string(),
        active_tag: e.tag().to_string(),
        tags,
        progress: e.cycle_progress(),
        cycle: e.settings().cycle_length,
        at_cycle_start: e.at_cycle_start(),
        icon_style: e.settings().tray.icon_style,
        colored_break_icon: e.settings().tray.colored_break_icon,
        show_title_in_tray: e.settings().tray.show_title_in_tray,
        commitment_locked: e.commitment_locked(),
        today_hourglasses,
        today_minutes,
        streak,
        window_visible: crate::gui::WINDOW_VISIBLE.load(Ordering::SeqCst),
    }
}

/// Escape underscores for `com.canonical.dbusmenu`, where a single `_` marks an
/// accelerator mnemonic and `__` renders a literal underscore.
fn escape_mnemonic(text: &str) -> String {
    text.replace('_', "__")
}

fn item(
    label: &str,
    enabled: bool,
    activate: impl Fn(&SharedApp) + Send + 'static,
) -> MenuItem<Tray> {
    let activate: Box<dyn Fn(&mut Tray) + Send> = Box::new(move |t: &mut Tray| {
        crate::gui::set_activation_token(ksni::current_xdg_activation_token());
        activate(&t.state);
    });
    MenuItem::Standard(StandardItem {
        label: escape_mnemonic(label),
        enabled,
        activate,
        ..Default::default()
    })
}

fn info_item(label: &str) -> MenuItem<Tray> {
    MenuItem::Standard(StandardItem {
        label: escape_mnemonic(label),
        enabled: false,
        ..Default::default()
    })
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "dev.hourglass.Hourglass".into()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn status(&self) -> Status {
        Status::Active
    }

    /// Left-click toggles the main Hourglass card (show if hidden, hide if visible).
    fn activate(&mut self, _x: i32, _y: i32) {
        crate::gui::set_activation_token(ksni::current_xdg_activation_token());
        crate::gui::TOGGLE_WINDOW_REQUESTED.store(true, Ordering::SeqCst);
    }

    /// Middle-click toggles Start / Pause (respecting Commitment Mode).
    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        let s = snapshot(&self.state);
        if s.commitment_locked {
            return;
        }
        let running = s.running();
        crate::gui::run_cmd(&self.state, false, move |e, now| {
            if running {
                e.pause(now)
            } else {
                e.start(now)
            }
        });
    }

    fn title(&self) -> String {
        let s = snapshot(&self.state);
        let time = s.time_text();
        if s.running() || s.paused() {
            let suffix = if s.paused() { " (paused)" } else { "" };
            if s.show_title_in_tray && !s.title.is_empty() && !s.phase.is_break() {
                format!("{} · {time}{suffix}", s.title)
            } else {
                format!("{time}{suffix}")
            }
        } else if s.show_title_in_tray && !s.title.is_empty() && !s.phase.is_break() {
            format!("{} · {time}", s.title)
        } else {
            "Hourglass".into()
        }
    }

    /// Leave `IconName` empty so every SNI host (Quickshell, KDE, GNOME, Waybar,
    /// XFCE, Swaybar) renders our dynamic `icon_pixmap` reflecting style, break
    /// tint, and remaining progress without requiring an external theme cache.
    fn icon_name(&self) -> String {
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let key = snapshot(&self.state).icon_key();
        let mut cache = self.icon_cache.lock().expect("icon cache");
        if let Some((cached_key, icons)) = cache.as_ref() {
            if *cached_key == key {
                return icons.clone();
            }
        }
        let icons = render_tray_icons(key);
        *cache = Some((key, icons.clone()));
        icons
    }

    fn icon_accessible_desc(&self) -> String {
        let s = snapshot(&self.state);
        format!("Hourglass {} {}", s.phase.human(), s.time_text())
    }

    fn x_ayatana_label(&self) -> String {
        let s = snapshot(&self.state);
        let time = s.time_text();
        if s.show_title_in_tray && !s.title.is_empty() && !s.phase.is_break() {
            format!("{} · {time}", s.title)
        } else {
            time
        }
    }

    fn x_ayatana_label_guide(&self) -> String {
        let s = snapshot(&self.state);
        if s.show_title_in_tray {
            "Hourglass · 88:88".into()
        } else {
            "88:88".into()
        }
    }

    fn tool_tip(&self) -> ToolTip {
        let s = snapshot(&self.state);
        let name = if s.phase.is_break() || s.title.is_empty() {
            s.phase.human().to_string()
        } else {
            s.title.clone()
        };
        let state = if s.running() {
            ""
        } else if s.paused() {
            " (paused)"
        } else {
            " (pending)"
        };
        let rem = s.time_text();
        let mut desc = format!(
            "Hourglass {} of {} · Today: {} ({}m)",
            s.progress, s.cycle, s.today_hourglasses, s.today_minutes
        );
        if s.streak > 0 {
            desc.push_str(&format!(" · {}d streak", s.streak));
        }
        ToolTip {
            title: format!("Hourglass — {name}{state} · {rem}"),
            description: desc,
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let s = snapshot(&self.state);
        let phase_label = if s.phase.is_break() || s.title.is_empty() {
            s.phase.human().to_string()
        } else {
            s.title.clone()
        };
        let state_tag = if s.running() {
            ""
        } else if s.paused() {
            " (paused)"
        } else {
            " (pending)"
        };
        let status_header = format!(
            "{phase_label} {}/{} · {}{state_tag}",
            s.progress,
            s.cycle,
            s.time_text()
        );

        let noun = if s.today_hourglasses == 1 { "hourglass" } else { "hourglasses" };
        let today_header = if s.streak > 0 {
            format!(
                "Today: {} {noun} · {}m · {}d streak",
                s.today_hourglasses, s.today_minutes, s.streak
            )
        } else {
            format!("Today: {} {noun} · {}m", s.today_hourglasses, s.today_minutes)
        };

        let toggle_label = if s.paused() {
            "Resume"
        } else if s.running() {
            "Pause"
        } else {
            "Start"
        };
        let skip_label = if s.phase == Phase::Hourglass { "Skip" } else { "Skip break" };

        let mut tag_items: Vec<MenuItem<Self>> = Vec::with_capacity(s.tags.len() + 1);
        tag_items.push(
            CheckmarkItem {
                label: "None".into(),
                checked: s.active_tag.is_empty(),
                enabled: !s.phase.is_break(),
                activate: Box::new(|t: &mut Tray| {
                    let mut app = t.state.lock().expect("app lock");
                    let _ = app.select_tag("");
                }),
                ..Default::default()
            }
            .into(),
        );
        for tag in &s.tags {
            let tag_name = tag.clone();
            let checked = s.active_tag == *tag;
            tag_items.push(
                CheckmarkItem {
                    label: escape_mnemonic(tag),
                    checked,
                    enabled: !s.phase.is_break(),
                    activate: Box::new(move |t: &mut Tray| {
                        let mut app = t.state.lock().expect("app lock");
                        let _ = app.select_tag(&tag_name);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        let tag_menu_label = if s.active_tag.is_empty() {
            "Tag".to_string()
        } else {
            format!("Tag: {}", s.active_tag)
        };

        let window_label = if s.window_visible { "Hide Hourglass" } else { "Show Hourglass" };

        vec![
            info_item(&status_header),
            info_item(&today_header),
            MenuItem::Separator,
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
            item("Restart cycle", !s.commitment_locked && !s.at_cycle_start, |state| {
                crate::gui::run_cmd(state, false, |e, now| e.reset(now));
            }),
            SubMenu {
                label: escape_mnemonic(&tag_menu_label),
                enabled: !s.phase.is_break(),
                submenu: tag_items,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            item(window_label, true, |_state| {
                crate::gui::TOGGLE_WINDOW_REQUESTED.store(true, Ordering::SeqCst);
            }),
            item("Mini timer", true, |_state| {
                crate::gui::MINI_REQUESTED.store(true, Ordering::SeqCst);
            }),
            item("Statistics", true, |_state| {
                crate::gui::STATS_REQUESTED.store(true, Ordering::SeqCst);
            }),
            item("Settings", true, |_state| {
                crate::gui::SETTINGS_REQUESTED.store(true, Ordering::SeqCst);
            }),
            MenuItem::Separator,
            item("Quit Hourglass", true, |_state| {
                crate::gui::QUIT_REQUESTED.store(true, Ordering::SeqCst);
            }),
        ]
    }
}

/// Spawn the tray service (§5.6) and keep its handle updated whenever engine
/// state or window visibility changes, or every second while actively counting.
pub fn spawn(state: SharedApp, rx: Receiver<AppUpdate>) -> TrayController {
    let (msg_tx, msg_rx) = async_std::channel::unbounded::<TrayMsg>();
    let controller = TrayController { tx: msg_tx.clone() };

    // Forward engine AppUpdates into the async tray channel.
    std::thread::Builder::new()
        .name("tray-events".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                while rx.try_recv().is_ok() {}
                if msg_tx.try_send(TrayMsg::Refresh).is_err() {
                    break;
                }
            }
        })
        .expect("spawn tray-events thread");

    std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || {
            async_std::task::block_on(async move {
                // `assume_sni_available(true)` keeps the tray alive if Hourglass
                // launches at login before the desktop panel's StatusNotifierWatcher
                // starts, and automatically re-registers after panel restarts.
                let tray = Tray { state: state.clone(), icon_cache: Mutex::new(None) };
                let handle = match tray.assume_sni_available(true).spawn().await {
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

                    let mut shutdown = false;
                    if running {
                        match async_std::future::timeout(Duration::from_secs(1), msg_rx.recv())
                            .await
                        {
                            Ok(Ok(TrayMsg::Shutdown)) | Ok(Err(_)) => shutdown = true,
                            Ok(Ok(TrayMsg::Refresh)) | Err(_) => {}
                        }
                    } else {
                        match msg_rx.recv().await {
                            Ok(TrayMsg::Shutdown) | Err(_) => shutdown = true,
                            Ok(TrayMsg::Refresh) => {}
                        }
                    }

                    while let Ok(msg) = msg_rx.try_recv() {
                        if msg == TrayMsg::Shutdown {
                            shutdown = true;
                        }
                    }

                    if shutdown {
                        handle.shutdown().await;
                        break;
                    }

                    let _ = handle.update(|_| {}).await;
                }
            });
        })
        .expect("spawn tray thread");

    controller
}

// ---- Dynamic ARGB32 tray icon rendering (§5.6) ----

fn palette(key: IconKey) -> ((f64, f64, f64), (f64, f64, f64)) {
    let dark_outline = (0.10, 0.11, 0.14);
    if key.phase_is_break && key.colored_break_icon {
        let fg = match key.state {
            SessionState::Running => (0.28, 0.66, 0.98),
            SessionState::Paused => (0.45, 0.72, 0.94),
            SessionState::Pending => (0.38, 0.68, 0.96),
        };
        (fg, dark_outline)
    } else {
        let fg = match key.state {
            SessionState::Running => (0.95, 0.44, 0.28),
            SessionState::Paused => (0.92, 0.72, 0.22),
            SessionState::Pending => (0.92, 0.93, 0.96),
        };
        (fg, dark_outline)
    }
}

fn render_tray_icons(key: IconKey) -> Vec<Icon> {
    ICON_SIZES.iter().filter_map(|&size| render_icon_at(key, size)).collect()
}

fn render_icon_at(key: IconKey, size: i32) -> Option<Icon> {
    let mut surface = ImageSurface::create(Format::ARgb32, size, size).ok()?;
    {
        let cr = Context::new(&surface).ok()?;
        let s = f64::from(size);
        cr.scale(s / 24.0, s / 24.0);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);

        let frac = f64::from(key.bucket) / f64::from(PROGRESS_BUCKETS);
        let (fg, outline) = palette(key);

        match key.style {
            IconStyle::Default => draw_hourglass_default(&cr, frac, fg, outline, key.state),
            IconStyle::Classic => draw_hourglass_classic(&cr, frac, fg, outline, key.state),
            IconStyle::Solid => draw_hourglass_solid(&cr, frac, fg, outline),
            IconStyle::Circular => draw_circular(&cr, frac, fg, outline, key.state),
            IconStyle::ProgressBar => draw_progress_bar(&cr, frac, fg, outline),
        }
    }
    surface.flush();

    let stride = surface.stride() as usize;
    let raw = surface.data().ok()?;
    let w = size as usize;
    let h = size as usize;
    let mut argb = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &raw[y * stride..y * stride + w * 4];
        for &px_bytes in row.as_chunks::<4>().0 {
            // Cairo Format::ARgb32 stores native-endian premultiplied ARGB.
            // Convert to straight big-endian ARGB32 per SNI spec so hosts
            // encoding straight RGBA/PNG have clean anti-aliased edges.
            let px = u32::from_ne_bytes([px_bytes[0], px_bytes[1], px_bytes[2], px_bytes[3]]);
            let a = ((px >> 24) & 0xff) as u8;
            let (r, g, b) = if a == 0 {
                (0, 0, 0)
            } else if a == 255 {
                (((px >> 16) & 0xff) as u8, ((px >> 8) & 0xff) as u8, (px & 0xff) as u8)
            } else {
                let af = f32::from(a);
                let unpremul = |c: u32| -> u8 {
                    ((c as f32 * 255.0 / af).round().clamp(0.0, 255.0)) as u8
                };
                (
                    unpremul((px >> 16) & 0xff),
                    unpremul((px >> 8) & 0xff),
                    unpremul(px & 0xff),
                )
            };
            argb.extend_from_slice(&[a, r, g, b]);
        }
    }
    Some(Icon { width: size, height: size, data: argb })
}

fn hourglass_chamber_path(cr: &Context) {
    cr.move_to(5.5, 3.0);
    cr.line_to(18.5, 3.0);
    cr.curve_to(18.5, 8.2, 14.0, 10.6, 13.0, 12.0);
    cr.curve_to(14.0, 13.4, 18.5, 15.8, 18.5, 21.0);
    cr.line_to(5.5, 21.0);
    cr.curve_to(5.5, 15.8, 10.0, 13.4, 11.0, 12.0);
    cr.curve_to(10.0, 10.6, 5.5, 8.2, 5.5, 3.0);
    cr.close_path();
}

fn draw_hourglass_default(
    cr: &Context,
    frac: f64,
    fg: (f64, f64, f64),
    outline: (f64, f64, f64),
    state: SessionState,
) {
    // Subtle dark backing for legibility on both light and dark panels.
    hourglass_chamber_path(cr);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.58);
    let _ = cr.fill_preserve();
    cr.set_line_width(3.6);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.72);
    let _ = cr.stroke();

    // Sand clipped to the inner glass silhouette.
    let _ = cr.save();
    hourglass_chamber_path(cr);
    cr.clip();
    cr.set_source_rgba(fg.0, fg.1, fg.2, 0.85);
    // Top chamber (y: 4..11.5) drains proportionally with `frac`.
    let top_h = 7.5 * frac;
    if top_h > 0.3 {
        cr.rectangle(5.0, 11.5 - top_h, 14.0, top_h);
        let _ = cr.fill();
    }
    // Bottom chamber (y: 13.0..20.5) fills with elapsed `1 - frac`.
    let bot_h = 7.5 * (1.0 - frac);
    if bot_h > 0.3 {
        cr.rectangle(5.0, 20.5 - bot_h, 14.0, bot_h);
        let _ = cr.fill();
    }
    let _ = cr.restore();

    // Crisp foreground frame + top/bottom caps.
    hourglass_chamber_path(cr);
    cr.set_line_width(1.9);
    cr.set_source_rgb(fg.0, fg.1, fg.2);
    let _ = cr.stroke();

    for y in [2.6, 21.4] {
        cr.move_to(4.2, y);
        cr.line_to(19.8, y);
        cr.set_line_width(3.4);
        cr.set_source_rgba(outline.0, outline.1, outline.2, 0.72);
        let _ = cr.stroke_preserve();
        cr.set_line_width(2.0);
        cr.set_source_rgb(fg.0, fg.1, fg.2);
        let _ = cr.stroke();
    }

    if state == SessionState::Paused {
        draw_pause_badge(cr, outline);
    }
}

fn draw_hourglass_classic(
    cr: &Context,
    frac: f64,
    fg: (f64, f64, f64),
    outline: (f64, f64, f64),
    state: SessionState,
) {
    // Classic straight-angled two-triangle hourglass.
    let trace = |cr: &Context| {
        cr.move_to(5.0, 3.0);
        cr.line_to(19.0, 3.0);
        cr.line_to(12.0, 12.0);
        cr.line_to(19.0, 21.0);
        cr.line_to(5.0, 21.0);
        cr.line_to(12.0, 12.0);
        cr.close_path();
    };

    trace(cr);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.55);
    let _ = cr.fill_preserve();
    cr.set_line_width(3.4);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.75);
    let _ = cr.stroke();

    let _ = cr.save();
    trace(cr);
    cr.clip();
    cr.set_source_rgba(fg.0, fg.1, fg.2, 0.88);
    let top_h = 8.0 * frac;
    if top_h > 0.3 {
        cr.rectangle(4.0, 11.5 - top_h, 16.0, top_h);
        let _ = cr.fill();
    }
    let bot_h = 8.0 * (1.0 - frac);
    if bot_h > 0.3 {
        cr.rectangle(4.0, 20.5 - bot_h, 16.0, bot_h);
        let _ = cr.fill();
    }
    let _ = cr.restore();

    trace(cr);
    cr.set_line_width(1.8);
    cr.set_source_rgb(fg.0, fg.1, fg.2);
    let _ = cr.stroke();

    for y in [2.6, 21.4] {
        cr.move_to(3.8, y);
        cr.line_to(20.2, y);
        cr.set_line_width(2.2);
        cr.set_source_rgb(fg.0, fg.1, fg.2);
        let _ = cr.stroke();
    }

    if state == SessionState::Paused {
        draw_pause_badge(cr, outline);
    }
}

fn draw_hourglass_solid(
    cr: &Context,
    frac: f64,
    fg: (f64, f64, f64),
    outline: (f64, f64, f64),
) {
    hourglass_chamber_path(cr);
    cr.set_line_width(3.4);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.78);
    let _ = cr.stroke_preserve();
    cr.set_source_rgb(fg.0, fg.1, fg.2);
    let _ = cr.fill();

    // Subtle dark neck cutout scaled by elapsed fraction so progress reads at a glance.
    let cutout_r = 1.6 + 1.4 * (1.0 - frac);
    cr.arc(12.0, 7.2, cutout_r * 0.75, 0.0, 2.0 * PI);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.45);
    let _ = cr.fill();

    for y in [2.6, 21.4] {
        cr.move_to(4.2, y);
        cr.line_to(19.8, y);
        cr.set_line_width(3.2);
        cr.set_source_rgba(outline.0, outline.1, outline.2, 0.78);
        let _ = cr.stroke_preserve();
        cr.set_line_width(2.0);
        cr.set_source_rgb(fg.0, fg.1, fg.2);
        let _ = cr.stroke();
    }
}

fn draw_circular(
    cr: &Context,
    frac: f64,
    fg: (f64, f64, f64),
    outline: (f64, f64, f64),
    state: SessionState,
) {
    let cx = 12.0;
    let cy = 12.0;
    let r = 8.4;

    // Dark backing disk + faint track.
    cr.arc(cx, cy, r + 1.8, 0.0, 2.0 * PI);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.62);
    let _ = cr.fill();

    cr.arc(cx, cy, r, 0.0, 2.0 * PI);
    cr.set_line_width(2.8);
    cr.set_source_rgba(fg.0, fg.1, fg.2, 0.24);
    let _ = cr.stroke();

    // Active countdown arc starting at 12 o'clock.
    if frac > 0.01 {
        let start = -PI * 0.5;
        let end = start + 2.0 * PI * frac;
        cr.arc(cx, cy, r, start, end);
        cr.set_line_width(3.0);
        cr.set_source_rgb(fg.0, fg.1, fg.2);
        let _ = cr.stroke();
    }

    // Center indicator: solid dot when running, pause bars when paused, hollow ring when pending.
    cr.set_source_rgb(fg.0, fg.1, fg.2);
    match state {
        SessionState::Running => {
            cr.arc(cx, cy, 2.4, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        SessionState::Paused => {
            cr.rectangle(cx - 2.6, cy - 3.0, 1.8, 6.0);
            cr.rectangle(cx + 0.8, cy - 3.0, 1.8, 6.0);
            let _ = cr.fill();
        }
        SessionState::Pending => {
            cr.arc(cx, cy, 2.4, 0.0, 2.0 * PI);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        }
    }
}

fn draw_progress_bar(
    cr: &Context,
    frac: f64,
    fg: (f64, f64, f64),
    outline: (f64, f64, f64),
) {
    let x = 2.5;
    let y = 7.5;
    let w = 19.0;
    let h = 9.0;
    let r = h * 0.5;

    rounded_rect(cr, x, y, w, h, r);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.68);
    let _ = cr.fill_preserve();
    cr.set_line_width(2.0);
    cr.set_source_rgb(fg.0, fg.1, fg.2);
    let _ = cr.stroke();

    let inner_pad = 2.3;
    let inner_w = (w - inner_pad * 2.0) * frac;
    let inner_h = h - inner_pad * 2.0;
    if inner_w > 0.6 {
        rounded_rect(
            cr,
            x + inner_pad,
            y + inner_pad,
            inner_w.max(inner_h.min(inner_w)),
            inner_h,
            (inner_h * 0.5).min(inner_w * 0.5),
        );
        cr.set_source_rgb(fg.0, fg.1, fg.2);
        let _ = cr.fill();
    }
}

fn draw_pause_badge(cr: &Context, outline: (f64, f64, f64)) {
    // Crisp mini pause pill in the bottom-right corner.
    let bx = 14.5;
    let by = 14.5;
    cr.arc(bx + 3.5, by + 3.5, 4.6, 0.0, 2.0 * PI);
    cr.set_source_rgba(outline.0, outline.1, outline.2, 0.92);
    let _ = cr.fill();

    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.rectangle(bx + 1.7, by + 1.5, 1.3, 4.0);
    cr.rectangle(bx + 4.0, by + 1.5, 1.3, 4.0);
    let _ = cr.fill();
}

fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_icon_styles_at_valid_dimensions() {
        let styles = [
            IconStyle::Default,
            IconStyle::Classic,
            IconStyle::Solid,
            IconStyle::Circular,
            IconStyle::ProgressBar,
        ];
        for style in styles {
            for state in [SessionState::Pending, SessionState::Running, SessionState::Paused] {
                for phase_is_break in [false, true] {
                    let key = IconKey {
                        style,
                        phase_is_break,
                        state,
                        colored_break_icon: true,
                        bucket: 12,
                    };
                    let icons = render_tray_icons(key);
                    assert_eq!(icons.len(), ICON_SIZES.len());
                    for (icon, &expected) in icons.iter().zip(ICON_SIZES.iter()) {
                        assert_eq!(icon.width, expected);
                        assert_eq!(icon.height, expected);
                        assert_eq!(icon.data.len(), (expected * expected * 4) as usize);
                        // Ensure non-empty alpha channel (something was drawn).
                        assert!(icon.data.iter().step_by(4).any(|&a| a > 0));
                    }
                }
            }
        }
    }

    #[test]
    fn escapes_dbusmenu_mnemonics() {
        assert_eq!(escape_mnemonic("deep_work"), "deep__work");
        assert_eq!(escape_mnemonic("a_b_c"), "a__b__c");
    }
}
