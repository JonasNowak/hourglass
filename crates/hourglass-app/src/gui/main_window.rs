//! Main window: Flow-style borderless floating card (drag anywhere via
//! gtk::WindowHandle) hosting the timer, in-window compact pill, statistics,
//! and settings views in one smoothly resizing `gtk::Stack`. The active GTK4 /
//! libadwaita palette colors the card and the Cairo canvases (`.hg-accent-probe`).

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::cairo;
use gtk::{gio, glib};

use super::settings_dialog::SettingsView;
use super::stats_window::StatsView;
use super::{fmt_time, run_cmd, snapshot, SharedApp};
use hourglass_core::phase::{Phase, SessionState};

const CARD_W: i32 = 380;
const TIMER_H: i32 = 256;
const PILL_W: i32 = 176;
const PILL_H: i32 = 72;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DotsState {
    progress: u32,
    total: u32,
    phase: Phase,
    running: bool,
    /// Pending Hourglass 1 at cycle start: plain `● ○ ○ ○` row.
    fresh: bool,
}

pub struct MainWindow {
    pub win: gtk::ApplicationWindow,
    stack: gtk::Stack,
    // Timer view.
    time_label: gtk::Label,
    title_stack: gtk::Stack,
    title_label: gtk::Label,
    title_entry: gtk::Entry,
    dots_area: gtk::DrawingArea,
    dots_state: Rc<std::cell::RefCell<DotsState>>,
    prev_rev: gtk::Revealer,
    next_rev: gtk::Revealer,
    skip_rev: gtk::Revealer,
    skip_btn: gtk::Button,
    play_btn: gtk::Button,
    play_img: gtk::Image,
    reset_btn: gtk::Button,
    card_hovered: Rc<Cell<bool>>,
    on_break: Rc<Cell<bool>>,
    // Pill view.
    pill_label: gtk::Label,
    // Sub views.
    stats: Rc<StatsView>,
    settings: Rc<SettingsView>,
}

impl MainWindow {
    pub fn new(app: &adw::Application, state: &SharedApp) -> Self {
        let win = gtk::ApplicationWindow::new(app);
        win.set_title(Some("Hourglass"));
        win.set_resizable(false);
        win.set_decorated(false);
        win.set_default_size(CARD_W, TIMER_H);
        win.add_css_class("hg-window");

        let card_hovered = Rc::new(Cell::new(false));
        let on_break = Rc::new(Cell::new(false));
        let dots_state = Rc::new(std::cell::RefCell::new(DotsState {
            progress: 1,
            total: 4,
            phase: Phase::Hourglass,
            running: false,
            fresh: true,
        }));

        // ---- Timer view ----
        // Top-right icon row: restart, statistics, overflow menu.
        let reset_btn = icon_button("hg-restart-symbolic", "Restart cycle");
        reset_btn.set_visible(false);
        {
            let state2 = state.clone();
            reset_btn.connect_clicked(move |_| run_cmd(&state2, false, |e, now| e.reset(now)));
        }

        let stats_btn = icon_button("hourglass-stats-symbolic", "Statistics (Ctrl+I)");
        stats_btn.set_action_name(Some("app.stats"));

        let tag_menu = gio::Menu::new();
        let menu_model = gio::Menu::new();
        menu_model.append_submenu(Some("Tag"), &tag_menu);
        let section = gio::Menu::new();
        let pill_item = gio::MenuItem::new(Some("Compact Pill"), None);
        pill_item.set_action_and_target_value(Some("hg.view"), Some(&"pill".to_variant()));
        section.append_item(&pill_item);
        let settings_item = gio::MenuItem::new(Some("Settings"), None);
        settings_item.set_action_and_target_value(Some("hg.view"), Some(&"settings".to_variant()));
        section.append_item(&settings_item);
        section.append(Some("Hide Window"), Some("app.hide-window"));
        menu_model.append_section(None, &section);
        let quit_section = gio::Menu::new();
        quit_section.append(Some("Quit Hourglass"), Some("app.quit"));
        menu_model.append_section(None, &quit_section);

        let menu_btn = gtk::MenuButton::new();
        menu_btn.set_icon_name("hg-more-symbolic");
        menu_btn.set_tooltip_text(Some("Menu"));
        menu_btn.set_menu_model(Some(&menu_model));

        let top_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top_bar.set_halign(gtk::Align::End);
        top_bar.set_margin_top(8);
        top_bar.set_margin_end(10);
        top_bar.append(&reset_btn);
        top_bar.append(&stats_btn);
        top_bar.append(&menu_btn);

        // Phase / session title: plain centered label swapping to an inline entry.
        let title_label = gtk::Label::new(Some("Hourglass"));
        title_label.add_css_class("hg-title-label");
        title_label.set_tooltip_text(Some("Click to rename this Hourglass"));

        let title_entry = gtk::Entry::new();
        title_entry.set_placeholder_text(Some("Hourglass"));
        title_entry.set_width_chars(18);
        title_entry.set_max_width_chars(24);
        gtk::prelude::EditableExt::set_alignment(&title_entry, 0.5);
        title_entry.add_css_class("hg-inline-entry");
        title_entry.set_halign(gtk::Align::Center);
        title_entry.set_hexpand(true);

        let title_stack = gtk::Stack::new();
        title_stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        title_stack.set_transition_duration(120);
        title_stack.add_named(&title_label, Some("label"));
        title_stack.add_named(&title_entry, Some("entry"));
        title_stack.set_visible_child_name("label");

        // Giant countdown digits.
        let time_label = gtk::Label::new(Some("25:00"));
        time_label.add_css_class("hg-timer-digits");
        time_label.set_halign(gtk::Align::Center);
        time_label.set_tooltip_text(Some("Double-click or long-press to change duration"));

        // Cycle indicator: hover-revealed < dots >.
        let prev_btn = step_button("go-previous-symbolic", "Previous session");
        let next_btn = step_button("go-next-symbolic", "Next session");
        {
            let state2 = state.clone();
            prev_btn.connect_clicked(move |_| run_cmd(&state2, false, |e, now| e.previous(now)));
        }
        {
            let state2 = state.clone();
            next_btn.connect_clicked(move |_| run_cmd(&state2, false, |e, now| e.next(now)));
        }

        let dots_area = gtk::DrawingArea::new();
        dots_area.set_content_height(14);
        dots_area.set_content_width(dots_width(*dots_state.borrow()));
        dots_area.set_valign(gtk::Align::Center);
        dots_area.add_css_class("hg-accent-probe");
        {
            let dots_state2 = dots_state.clone();
            dots_area.set_draw_func(move |area, cr: &cairo::Context, w, h| {
                let st = *dots_state2.borrow();
                draw_cycle(area, cr, w, h, st);
            });
        }

        let prev_rev = gtk::Revealer::new();
        prev_rev.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        prev_rev.set_transition_duration(140);
        prev_rev.set_valign(gtk::Align::Center);
        prev_rev.set_child(Some(&prev_btn));

        let next_rev = gtk::Revealer::new();
        next_rev.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        next_rev.set_transition_duration(140);
        next_rev.set_valign(gtk::Align::Center);
        next_rev.set_child(Some(&next_btn));

        let cycle_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        cycle_row.set_halign(gtk::Align::Center);
        cycle_row.set_margin_top(8);
        cycle_row.append(&prev_rev);
        cycle_row.append(&dots_area);
        cycle_row.append(&next_rev);

        // Play circle + hover ghost skip.
        let play_img = gtk::Image::from_icon_name("hg-play-symbolic");
        play_img.set_pixel_size(20);
        let play_btn = gtk::Button::new();
        play_btn.set_child(Some(&play_img));
        play_btn.add_css_class("hg-play-circle");
        play_btn.set_tooltip_text(Some("Start (Space)"));
        {
            let state2 = state.clone();
            play_btn.connect_clicked(move |_| {
                let running = snapshot(&state2).state == SessionState::Running;
                run_cmd(&state2, false, move |e, now| if running { e.pause(now) } else { e.start(now) });
            });
        }

        let skip_btn = gtk::Button::with_label("Skip");
        skip_btn.add_css_class("hg-ghost-btn");
        skip_btn.set_valign(gtk::Align::Center);
        skip_btn.set_tooltip_text(Some("Skip session (Ctrl+S)"));
        {
            let state2 = state.clone();
            skip_btn.connect_clicked(move |_| run_cmd(&state2, false, |e, now| e.skip(now)));
        }

        let skip_rev = gtk::Revealer::new();
        skip_rev.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        skip_rev.set_transition_duration(140);
        skip_rev.set_valign(gtk::Align::Center);
        skip_rev.set_child(Some(&skip_btn));

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        controls.set_halign(gtk::Align::Center);
        controls.set_margin_top(10);
        controls.append(&play_btn);
        controls.append(&skip_rev);

        let center = gtk::Box::new(gtk::Orientation::Vertical, 0);
        center.set_vexpand(true);
        center.set_valign(gtk::Align::Center);
        center.append(&title_stack);
        center.append(&time_label);
        center.append(&cycle_row);
        center.append(&controls);

        let timer_view = gtk::Box::new(gtk::Orientation::Vertical, 0);
        timer_view.set_size_request(CARD_W, TIMER_H);
        timer_view.append(&top_bar);
        timer_view.append(&center);

        // Card hover reveals the step chevrons and the ghost skip pill.
        {
            let motion = gtk::EventControllerMotion::new();
            let hovered = card_hovered.clone();
            let prev_rev2 = prev_rev.clone();
            let next_rev2 = next_rev.clone();
            let skip_rev2 = skip_rev.clone();
            motion.connect_enter(move |_, _, _| {
                hovered.set(true);
                prev_rev2.set_reveal_child(true);
                next_rev2.set_reveal_child(true);
                skip_rev2.set_reveal_child(true);
            });
            let hovered2 = card_hovered.clone();
            let on_break3 = on_break.clone();
            let prev_rev3 = prev_rev.clone();
            let next_rev3 = next_rev.clone();
            let skip_rev3 = skip_rev.clone();
            motion.connect_leave(move |_| {
                hovered2.set(false);
                prev_rev3.set_reveal_child(false);
                next_rev3.set_reveal_child(false);
                skip_rev3.set_reveal_child(on_break3.get());
            });
            timer_view.add_controller(motion);
        }

        // ---- Compact pill view ----
        let pill_label = gtk::Label::new(Some("25:00"));
        pill_label.add_css_class("hg-pill-digits");
        pill_label.set_halign(gtk::Align::Center);
        pill_label.set_valign(gtk::Align::Center);
        pill_label.set_hexpand(true);
        pill_label.set_vexpand(true);

        let pill_expand = gtk::Button::from_icon_name("view-fullscreen-symbolic");
        pill_expand.add_css_class("flat");
        pill_expand.add_css_class("circular");
        pill_expand.set_tooltip_text(Some("Expand"));
        pill_expand.set_valign(gtk::Align::Center);
        pill_expand.set_halign(gtk::Align::End);
        pill_expand.set_margin_end(4);

        let pill_hover_rev = gtk::Revealer::new();
        pill_hover_rev.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        pill_hover_rev.set_transition_duration(120);
        pill_hover_rev.set_valign(gtk::Align::Center);
        pill_hover_rev.set_halign(gtk::Align::End);
        pill_hover_rev.set_child(Some(&pill_expand));

        let pill_overlay = gtk::Overlay::new();
        pill_overlay.set_child(Some(&pill_label));
        pill_overlay.add_overlay(&pill_hover_rev);

        let pill_view = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pill_view.add_css_class("hg-mini-pill");
        pill_view.set_size_request(PILL_W, PILL_H);
        pill_view.append(&pill_overlay);

        // ---- Assemble the stack + window ----
        let stats = StatsView::new(&win, state);
        let settings = SettingsView::new(&win, state);

        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(180);
        stack.add_named(&timer_view, Some("timer"));
        stack.add_named(&pill_view, Some("pill"));
        stack.add_named(stats.widget(), Some("stats"));
        stack.add_named(settings.widget(), Some("settings"));

        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&stack));
        win.set_child(Some(&handle));

        // Closing the main window hides it so the daemon + tray keep running (§5.5).
        win.connect_close_request(|w| {
            w.set_visible(false);
            glib::Propagation::Stop
        });

        // ---- Duration picker popover (§4.7) ----
        // Race-free priming: the (phase, minutes) baseline ignores no-op spins.
        let dur_spin = adw::SpinRow::with_range(1.0, 90.0, 1.0);
        dur_spin.set_title("Minutes");

        let presets_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        presets_box.set_halign(gtk::Align::Center);
        presets_box.set_margin_top(10);
        for mins in [15u32, 25, 30, 45, 60] {
            let b = gtk::Button::with_label(&mins.to_string());
            b.add_css_class("hg-preset-btn");
            {
                let spin = dur_spin.clone();
                b.connect_clicked(move |_| spin.set_value(f64::from(mins)));
            }
            presets_box.append(&b);
        }

        let dur_group = adw::PreferencesGroup::new();
        dur_group.add(&dur_spin);
        dur_group.set_margin_top(8);
        dur_group.set_margin_start(4);
        dur_group.set_margin_end(4);

        let dur_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dur_box.append(&presets_box);
        dur_box.append(&dur_group);
        dur_box.set_margin_bottom(6);

        let dur_popover = gtk::Popover::new();
        dur_popover.set_autohide(true);
        dur_popover.set_child(Some(&dur_box));
        dur_popover.set_parent(&time_label);

        let baseline: Rc<Cell<(Phase, u32)>> = Rc::new(Cell::new((Phase::Hourglass, 0)));
        {
            let state2 = state.clone();
            let popover_c = dur_popover.clone();
            let baseline2 = baseline.clone();
            dur_spin.connect_notify_local(Some("value"), move |r, _| {
                let mins = r.value() as u32;
                let (phase, base_mins) = baseline2.get();
                let cur = {
                    let app = state2.lock().expect("app lock");
                    (app.engine.phase(), app.engine.settings().minutes(app.engine.phase()))
                };
                if phase == cur.0 && mins == base_mins {
                    return; // priming or deliberate no-op
                }
                baseline2.set((cur.0, mins));
                let p = cur.0;
                run_cmd(&state2, true, move |e, now| e.set_duration(mins, Some(p), now));
                popover_c.popdown();
            });
        }
        let open_popover: Rc<dyn Fn(&SharedApp)> = {
            let spin = dur_spin.clone();
            let pop = dur_popover.clone();
            let baseline2 = baseline.clone();
            Rc::new(move |state: &SharedApp| {
                let (phase, minutes) = {
                    let app = state.lock().expect("app lock");
                    let p = app.engine.phase();
                    (p, app.engine.settings().minutes(p))
                };
                baseline2.set((phase, minutes));
                spin.set_value(f64::from(minutes));
                pop.popup();
            })
        };
        {
            let open2 = open_popover.clone();
            let state2 = state.clone();
            let long_press = gtk::GestureLongPress::new();
            long_press.connect_pressed(move |_, _, _| open2(&state2));
            time_label.add_controller(long_press);
        }
        {
            let open2 = open_popover.clone();
            let state2 = state.clone();
            let dbl_click = gtk::GestureClick::new();
            dbl_click.connect_pressed(move |_, n_press, _, _| {
                if n_press == 2 {
                    open2(&state2);
                }
            });
            time_label.add_controller(dbl_click);
        }

        // ---- Inline title editing (§4.5) ----
        {
            let gesture = gtk::GestureClick::new();
            let state2 = state.clone();
            let stack2 = title_stack.clone();
            let entry2 = title_entry.clone();
            gesture.connect_pressed(move |_, _, _, _| {
                let s = snapshot(&state2);
                if s.phase != Phase::Hourglass {
                    return; // breaks reject titles (§4.5)
                }
                entry2.set_text(&s.title);
                stack2.set_visible_child_name("entry");
                entry2.grab_focus();
            });
            title_label.add_controller(gesture);
        }
        {
            let state2 = state.clone();
            let stack2 = title_stack.clone();
            let entry2 = title_entry.clone();
            title_entry.connect_activate(move |_| {
                commit_title(&state2, &entry2, &stack2);
            });
        }
        {
            let state2 = state.clone();
            let stack2 = title_stack.clone();
            let entry2 = title_entry.clone();
            title_entry.connect_notify_local(Some("has-focus"), move |e, _| {
                if !e.has_focus() && stack2.visible_child_name().as_deref() == Some("entry") {
                    commit_title(&state2, &entry2, &stack2);
                }
            });
        }
        {
            let stack2 = title_stack.clone();
            let key = gtk::EventControllerKey::new();
            key.connect_key_pressed(move |_, keyval, _, _| {
                if keyval == gtk::gdk::Key::Escape {
                    stack2.set_visible_child_name("label");
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            title_entry.add_controller(key);
        }
        {
            let state2 = state.clone();
            title_entry.connect_changed(move |e| {
                let t = e.text().to_string();
                let mut app = state2.lock().expect("app lock");
                if app.engine.phase() == Phase::Hourglass && app.engine.title() != t {
                    let _ = app.execute(false, move |en, _| en.set_title(&t));
                }
            });
        }

        // ---- Window-scoped actions (tag submenu, in-card view switching) ----
        let actions = gio::SimpleActionGroup::new();
        {
            let act = gio::SimpleAction::new("view", Some(&String::static_variant_type()));
            let win2 = win.clone();
            let stack2 = stack.clone();
            let stats2 = stats.clone();
            let settings2 = settings.clone();
            let state2 = state.clone();
            act.connect_activate(move |_, param| {
                let name = param.and_then(|p| p.str()).unwrap_or("timer").to_string();
                match name.as_str() {
                    "stats" => stats2.refresh(&state2),
                    "settings" => settings2.show_page("timer", &state2),
                    _ => {}
                }
                set_card_view(&win2, &stack2, &name);
            });
            actions.add_action(&act);
        }
        {
            let act = gio::SimpleAction::new("tag", Some(&String::static_variant_type()));
            let state2 = state.clone();
            act.connect_activate(move |_, param| {
                let tag = param.and_then(|p| p.str()).unwrap_or("").to_string();
                let mut app = state2.lock().expect("app lock");
                if let Err(e) = app.select_tag(&tag) {
                    eprintln!("hourglass: tag error: {e}");
                }
            });
            actions.add_action(&act);
        }
        win.insert_action_group("hg", Some(&actions));

        // Tag submenu items target hg.tag::<title>; rebuild on every menu open.
        {
            let state2 = state.clone();
            let tag_menu2 = tag_menu.clone();
            menu_btn.connect_notify_local(Some("active"), move |mb, _| {
                if mb.is_active() {
                    rebuild_tag_menu(&tag_menu2, &state2);
                }
            });
        }
        rebuild_tag_menu(&tag_menu, state);


        // ---- Pill interactions: click toggles, double-click / expand returns to the card ----
        {
            let click = gtk::GestureClick::new();
            let state2 = state.clone();
            let win2 = win.clone();
            let stack2 = stack.clone();
            click.connect_pressed(move |_, n_press, _, _| {
                if n_press == 2 {
                    set_card_view(&win2, &stack2, "timer");
                } else {
                    let running = snapshot(&state2).state == SessionState::Running;
                    run_cmd(&state2, false, move |e, now| if running {
                        e.pause(now)
                    } else {
                        e.start(now)
                    });
                }
            });
            pill_view.add_controller(click);
        }
        {
            let win2 = win.clone();
            let stack2 = stack.clone();
            pill_expand.connect_clicked(move |_| set_card_view(&win2, &stack2, "timer"));
        }
        {
            let motion = gtk::EventControllerMotion::new();
            let rev = pill_hover_rev.clone();
            motion.connect_enter(move |_, _, _| rev.set_reveal_child(true));
            let rev2 = pill_hover_rev.clone();
            motion.connect_leave(move |_| rev2.set_reveal_child(false));
            pill_view.add_controller(motion);
        }

        Self {
            win,
            stack,
            time_label,
            title_stack,
            title_label,
            title_entry,
            dots_area,
            dots_state,
            prev_rev,
            next_rev,
            skip_rev,
            skip_btn,
            play_btn,
            play_img,
            reset_btn,
            card_hovered,
            on_break,
            pill_label,
            stats,
            settings,
        }
    }

    pub fn window(&self) -> gtk::ApplicationWindow {
        self.win.clone()
    }

    pub fn present(&self) {
        resize_to_view(&self.win, &self.stack);
        self.win.present();
    }

    pub fn hide(&self) {
        self.win.set_visible(false);
    }

    /// Switch the single floating card between views; entering stats/settings
    /// refreshes them against the live store.
    pub fn show_view(&self, name: &str, state: &SharedApp) {
        match name {
            "stats" => self.stats.refresh(state),
            "settings" => self.settings.show_page("timer", state),
            _ => {}
        }
        set_card_view(&self.win, &self.stack, name);
        self.win.present();
    }

    /// Open the settings view on a specific page (`timer`/`tags`/`alerts`/`more`).
    pub fn show_settings(&self, page: &str, state: &SharedApp) {
        self.settings.show_page(page, state);
        set_card_view(&self.win, &self.stack, "settings");
        self.win.present();
    }

    /// Open the statistics view on a specific period index (`0=D, 1=W, 2=M, 3=Y`).
    pub fn show_stats_period(&self, idx: usize, state: &SharedApp) {
        self.stats.show_period(idx, state);
        set_card_view(&self.win, &self.stack, "stats");
        self.win.present();
    }

    /// Esc semantics: from stats/settings/pill back to the timer; from the
    /// timer, hide the card (§5.5 keeps the daemon running).
    pub fn back_or_hide(&self) {
        if self.stack.visible_child_name().as_deref() == Some("timer") {
            self.win.set_visible(false);
        } else {
            set_card_view(&self.win, &self.stack, "timer");
        }
    }

    /// Refresh the statistics view if it is on screen (the record set changed).
    pub fn refresh_stats_if_visible(&self, state: &SharedApp) {
        if self.stack.visible_child_name().as_deref() == Some("stats") {
            self.stats.refresh(state);
        }
    }

    pub fn refresh(&self, state: &SharedApp) {
        let s = snapshot(state);
        self.time_label.set_text(&fmt_time(s.remaining));
        self.pill_label.set_text(&fmt_time(s.remaining));

        // Phase / title label with a subtle `· Tag` suffix (§4.5).
        let on_break = s.phase.is_break();
        let name = if on_break || s.title.is_empty() {
            s.phase.human()
        } else {
            s.title.as_str()
        };
        let text = if on_break || s.tag.is_empty() {
            name.to_string()
        } else {
            format!("{name} · {}", s.tag)
        };
        self.title_label.set_text(&text);

        // Cycle indicator.
        let next = DotsState {
            progress: s.cycle_progress,
            total: s.cycle_length,
            phase: s.phase,
            running: s.state == SessionState::Running,
            fresh: s.at_cycle_start,
        };
        {
            let mut cur = self.dots_state.borrow_mut();
            if *cur != next {
                *cur = next;
                drop(cur);
                self.dots_area.set_content_width(dots_width(next));
                self.dots_area.queue_draw();
            }
        }

        // Play / pause icon + tooltip.
        let running = s.state == SessionState::Running;
        let paused = s.state == SessionState::Paused;
        self.play_img
            .set_icon_name(Some(if running { "hg-pause-symbolic" } else { "hg-play-symbolic" }));
        self.play_btn.set_tooltip_text(Some(if paused {
            "Resume (Space)"
        } else if running {
            "Pause (Space)"
        } else {
            "Start (Space)"
        }));

        // Ghost skip: always on breaks, on hover during Hourglasses.
        self.on_break.set(on_break);
        let hover_visible = on_break || self.card_hovered.get();
        self.skip_rev.set_reveal_child(hover_visible);
        self.skip_btn.set_label(if on_break { "Skip break" } else { "Skip" });

        // §4.3: Commitment Mode locks controls on a running Hourglass.
        for r in [&self.prev_rev, &self.next_rev] {
            r.set_sensitive(!s.commitment_locked);
        }
        for b in [&self.skip_btn, &self.play_btn, &self.reset_btn] {
            b.set_sensitive(!s.commitment_locked);
        }
        self.reset_btn.set_visible(!s.at_cycle_start);

        // §4.5: inline title editing only on Hourglasses.
        if on_break && self.title_stack.visible_child_name().as_deref() == Some("entry") {
            self.title_stack.set_visible_child_name("label");
        }
        if !on_break
            && self.title_stack.visible_child_name().as_deref() == Some("label")
            && !self.title_entry.has_focus()
            && self.title_entry.text().as_str() != s.title
        {
            self.title_entry.set_text(&s.title);
        }
    }
}

/// Switch the card to `name` and resize the window to fit that view.
///
/// GTK4 sizes a window from its default size (clamped by the content
/// minimum), so a non-resizable window only changes size when the default
/// size is re-asserted — measuring the visible child keeps each view's
/// `set_size_request` the single source of truth for its card size.
fn set_card_view(win: &gtk::ApplicationWindow, stack: &gtk::Stack, name: &str) {
    stack.set_visible_child_name(name);
    resize_to_view(win, stack);
}

/// Resize the window to the current stack child's minimum size request.
fn resize_to_view(win: &gtk::ApplicationWindow, stack: &gtk::Stack) {
    if let Some(child) = stack.visible_child() {
        let (w, _, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
        let (h, _, _, _) = child.measure(gtk::Orientation::Vertical, w);
        let (w, h) = (w.max(1), h.max(1));
        let changed = (win.width(), win.height()) != (w, h);
        win.set_default_size(w, h);
        // Some tiling Wayland compositors lock a floating xdg_toplevel's geometry
        // on map and ignore client size updates while mapped; cycling visibility
        // forces a fresh configure at the new size.
        if changed && win.is_visible() && !win.is_fullscreen() {
            win.set_visible(false);
            win.set_visible(true);
        }
    }
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(18);
    let b = gtk::Button::new();
    b.set_child(Some(&img));
    b.add_css_class("hg-icon-btn");
    b.set_tooltip_text(Some(tooltip));
    b
}

fn step_button(icon: &str, tooltip: &str) -> gtk::Button {
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(14);
    let b = gtk::Button::new();
    b.set_child(Some(&img));
    b.add_css_class("hg-step-btn");
    b.set_tooltip_text(Some(tooltip));
    b
}

/// Width of the cycle indicator row for the given state.
fn dots_width(st: DotsState) -> i32 {
    let n = st.total.max(1) as f64;
    let dot = 12.0;
    let cap = 34.0;
    let gap = 10.0;
    let row = if st.fresh {
        n * dot + (n - 1.0) * gap
    } else {
        cap + (n - 1.0) * (dot + gap)
    };
    row as i32
}

/// Flow cycle indicator: pending at cycle start draws `● ○ ○ ○`; once
/// underway the active slot expands into a two-half capsule whose left half
/// fills during Hourglass focus and right half during Breaks. Everything is
/// tinted from the live accent color (`.hg-accent-probe`).
fn draw_cycle(area: &gtk::DrawingArea, cr: &cairo::Context, w: i32, h: i32, st: DotsState) {
    let n = st.total.max(1) as usize;
    let active = (st.progress.saturating_sub(1) as usize).min(n - 1);
    let dot_r = 6.0f64;
    let dot_d = dot_r * 2.0;
    let cap_w = 34.0f64;
    let gap = 10.0f64;
    let row_w = dots_width(st) as f64;
    let mut x = ((w as f64) - row_w) * 0.5;
    let cy = (h as f64) * 0.5;

    let c = area.color();
    let (r, g, b, base) = (c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
    let muted = 0.26;
    let fill_alpha = if st.running { 1.0 } else { 0.55 };

    for i in 0..n {
        if i == active && !st.fresh {
            // Two-half capsule: track + active half (Hourglass left, Break right).
            cr.set_source_rgba(r, g, b, base * 0.14);
            stadium(cr, x, cy - dot_r, cap_w, dot_d, dot_r);
            let _ = cr.fill();
            cr.set_source_rgba(r, g, b, base * fill_alpha);
            let half = cap_w / 2.0;
            let (fx, fw) = if st.phase.is_break() { (x + half, half) } else { (x, half) };
            stadium(cr, fx, cy - dot_r, fw, dot_d, dot_r);
            let _ = cr.fill();
            x += cap_w + gap;
        } else {
            let alpha = if i == active && st.fresh { 1.0 } else { muted };
            cr.set_source_rgba(r, g, b, base * alpha);
            cr.arc(x + dot_r, cy, dot_r, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            x += dot_d + gap;
        }
    }
}

fn stadium(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

/// Commit the inline title edit and swap back to the label.
fn commit_title(state: &SharedApp, entry: &gtk::Entry, title_stack: &gtk::Stack) {
    title_stack.set_visible_child_name("label");
    let t = entry.text().to_string();
    let mut app = state.lock().expect("app lock");
    if app.engine.phase() == Phase::Hourglass && app.engine.title() != t {
        let _ = app.execute(false, move |en, _| en.set_title(&t));
    }
}

fn rebuild_tag_menu(tag_menu: &gio::Menu, state: &SharedApp) {
    while tag_menu.n_items() > 0 {
        tag_menu.remove(0);
    }
    let untagged = gio::MenuItem::new(Some("Untagged"), None);
    untagged.set_action_and_target_value(Some("hg.tag"), Some(&"".to_variant()));
    tag_menu.append_item(&untagged);
    if let Ok(tags) = state.lock().expect("app lock").store.tags() {
        for t in tags {
            let item = gio::MenuItem::new(Some(&t.title), None);
            item.set_action_and_target_value(Some("hg.tag"), Some(&t.title.to_variant()));
            tag_menu.append_item(&item);
        }
    }
}
