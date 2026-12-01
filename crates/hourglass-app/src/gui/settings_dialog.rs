//! Settings view (§5 & §13.1): embedded in the main window card with a compact
//! `[ Timer | Tags | Alerts | More ]` segmented bar. Every control saves and
//! applies live immediately — no hidden Apply tab. Inline tag + preset editor.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib::{self, clone};
use uuid::Uuid;

use super::{bottom_nav, segmented, SharedApp};
use hourglass_core::blocker::BlockerMode;
use hourglass_core::settings::{Appearance, IconStyle, Settings};
use hourglass_core::tags::{Preset, Tag};

fn settings_of(state: &SharedApp) -> Settings {
    state.lock().expect("app lock").engine.settings().clone()
}

fn mutate_settings(state: &SharedApp, edit: impl FnOnce(&mut Settings)) {
    let mut app = state.lock().expect("app lock");
    let mut s = app.engine.settings().clone();
    edit(&mut s);
    if let Err(e) = app.update_settings(s) {
        eprintln!("hourglass: settings update failed: {e}");
    }
}

fn spin_row(title: &str, value: u32, min: f64, max: f64, step: f64) -> adw::SpinRow {
    let r = adw::SpinRow::with_range(min, max, step);
    r.set_title(title);
    r.set_value(f64::from(value));
    r
}

fn switch_row(title: &str, active: bool) -> adw::SwitchRow {
    let r = adw::SwitchRow::new();
    r.set_title(title);
    r.set_active(active);
    r
}

fn page_scrolled(content: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_child(Some(content));
    scroll
}

pub struct SettingsView {
    root: gtk::Box,
    win: gtk::Window,
    pages: gtk::Stack,
    page_btns: [gtk::ToggleButton; 4],
    preset_banner: adw::PreferencesGroup,
    tags_list: gtk::ListBox,
}

impl SettingsView {
    pub fn new(parent: &impl IsA<gtk::Window>, state: &SharedApp) -> Rc<Self> {
        let win: gtk::Window = parent.clone().upcast();
        let s = settings_of(state);

        let title = gtk::Label::new(Some("Settings"));
        title.add_css_class("hg-view-title");
        title.set_halign(gtk::Align::Start);

        let (seg, btns) = segmented(&["Timer", "Tags", "Alerts", "More"]);
        let [p_timer, p_tags, p_alerts, p_more] =
            [btns[0].clone(), btns[1].clone(), btns[2].clone(), btns[3].clone()];
        p_timer.set_active(true);

        // ---- Timer page (§5.1) ----
        let timer_box = gtk::Box::new(gtk::Orientation::Vertical, 12);

        let preset_banner = adw::PreferencesGroup::new();
        {
            let row = adw::ActionRow::new();
            row.set_title("Tag preset active");
            row.set_subtitle("Editing durations here will override the active tag preset.");
            let clear_btn = gtk::Button::with_label("Deselect tag");
            clear_btn.set_valign(gtk::Align::Center);
            {
                let state2 = state.clone();
                let banner = preset_banner.clone();
                clear_btn.connect_clicked(move |_| {
                    let _ = state2.lock().expect("app lock").select_tag("");
                    banner.set_visible(false);
                });
            }
            row.add_suffix(&clear_btn);
            preset_banner.add(&row);
            preset_banner.set_visible(state.lock().expect("app lock").preset_active());
        }

        let group = adw::PreferencesGroup::new();
        group.set_title("Durations &amp; Cycle");
        let hourglass_dur =
            spin_row("Hourglass duration (minutes)", s.hourglass_minutes, 1.0, 90.0, 1.0);
        let short_dur = spin_row("Short break (minutes)", s.short_break_minutes, 1.0, 90.0, 1.0);
        let long_dur = spin_row("Long break (minutes)", s.long_break_minutes, 1.0, 90.0, 1.0);
        let cycle_len = spin_row("Cycle (hourglasses per cycle)", s.cycle_length, 1.0, 10.0, 1.0);
        let auto_breaks = switch_row("Start breaks automatically", s.auto_start_breaks);
        let auto_hourglasses =
            switch_row("Start hourglasses automatically", s.auto_start_hourglasses);

        {
            let state2 = state.clone();
            hourglass_dur.connect_notify_local(Some("value"), move |r, _| {
                mutate_settings(&state2, |s| s.hourglass_minutes = r.value() as u32);
            });
        }
        {
            let state2 = state.clone();
            short_dur.connect_notify_local(Some("value"), move |r, _| {
                mutate_settings(&state2, |s| s.short_break_minutes = r.value() as u32);
            });
        }
        {
            let state2 = state.clone();
            long_dur.connect_notify_local(Some("value"), move |r, _| {
                mutate_settings(&state2, |s| s.long_break_minutes = r.value() as u32);
            });
        }
        {
            let state2 = state.clone();
            cycle_len.connect_notify_local(Some("value"), move |r, _| {
                mutate_settings(&state2, |s| s.cycle_length = r.value() as u32);
            });
        }
        {
            let state2 = state.clone();
            auto_breaks.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.auto_start_breaks = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            auto_hourglasses.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.auto_start_hourglasses = r.is_active());
            });
        }

        for r in [&hourglass_dur, &short_dur, &long_dur, &cycle_len] {
            group.add(r);
        }
        for r in [&auto_breaks, &auto_hourglasses] {
            group.add(r);
        }
        timer_box.append(&preset_banner);
        timer_box.append(&group);

        // ---- Tags page (§13.1) ----
        let tags_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let tags_host_group = adw::PreferencesGroup::new();
        tags_host_group.set_title("Session Tags &amp; Presets");
        tags_host_group.set_description(Some(
            "Assign a tag from the timer card's Tag menu. Tags with a preset override durations while selected.",
        ));

        let tags_list = gtk::ListBox::new();
        tags_list.set_selection_mode(gtk::SelectionMode::None);
        tags_list.add_css_class("boxed-list");
        tags_box.append(&tags_list);
        tags_host_group.add(&tags_box);

        let add_tag_btn = gtk::Button::with_label("Add Tag…");
        add_tag_btn.add_css_class("suggested-action");
        add_tag_btn.add_css_class("pill");
        add_tag_btn.set_halign(gtk::Align::Start);
        tags_host_group.set_header_suffix(Some(&add_tag_btn));

        // ---- Alerts page (§5.2) ----
        let alerts_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let group = adw::PreferencesGroup::new();
        group.set_title("Notifications &amp; Sound");
        let notif = switch_row("Desktop notifications", s.notifications_enabled);
        let quotes = switch_row("Show motivational quote on completion", s.show_quotes);

        let hg_sound = adw::ComboRow::new();
        hg_sound.set_title("Hourglass complete sound");
        hg_sound.set_model(Some(&gtk::StringList::new(&["Chime", "Silent"])));
        hg_sound.set_selected(u32::from(
            s.hourglass_complete_sound == "silent" || s.hourglass_complete_sound == "none",
        ));

        let brk_sound = adw::ComboRow::new();
        brk_sound.set_title("Break complete sound");
        brk_sound.set_model(Some(&gtk::StringList::new(&["Chime", "Silent"])));
        brk_sound.set_selected(u32::from(
            s.break_complete_sound == "silent" || s.break_complete_sound == "none",
        ));

        let vol = spin_row("Chime volume", u32::from(s.sound_volume), 0.0, 100.0, 5.0);
        let metronome = switch_row("Metronome tick during hourglasses", s.metronome);
        let metronome_vol = spin_row("Metronome volume", u32::from(s.metronome_volume), 0.0, 100.0, 5.0);

        {
            let state2 = state.clone();
            notif.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.notifications_enabled = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            quotes.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.show_quotes = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            hg_sound.connect_notify_local(Some("selected"), move |r, _| {
                let val = if r.selected() == 1 { "silent" } else { "chime" };
                mutate_settings(&state2, |s| s.hourglass_complete_sound = val.into());
            });
        }
        {
            let state2 = state.clone();
            brk_sound.connect_notify_local(Some("selected"), move |r, _| {
                let val = if r.selected() == 1 { "silent" } else { "chime" };
                mutate_settings(&state2, |s| s.break_complete_sound = val.into());
            });
        }
        {
            let state2 = state.clone();
            vol.connect_notify_local(Some("value"), move |r, _| {
                mutate_settings(&state2, |s| s.sound_volume = r.value() as u8);
            });
        }
        {
            let state2 = state.clone();
            metronome.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.metronome = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            metronome_vol.connect_notify_local(Some("value"), move |r, _| {
                mutate_settings(&state2, |s| s.metronome_volume = r.value() as u8);
            });
        }

        group.add(&notif);
        group.add(&quotes);
        group.add(&hg_sound);
        group.add(&brk_sound);
        group.add(&vol);
        group.add(&metronome);
        group.add(&metronome_vol);
        alerts_box.append(&group);

        // ---- More page (§5.3–5.7) ----
        let more_box = gtk::Box::new(gtk::Orientation::Vertical, 12);

        let group = adw::PreferencesGroup::new();
        group.set_title("Appearance &amp; Focus");
        let appearance = adw::ComboRow::new();
        appearance.set_title("Appearance");
        appearance.set_model(Some(&gtk::StringList::new(&["System", "Light", "Dark"])));
        appearance.set_selected(match s.appearance {
            Appearance::System => 0,
            Appearance::Light => 1,
            Appearance::Dark => 2,
        });
        let commitment = switch_row(
            "Commitment Mode (lock controls on running Hourglass)",
            s.commitment_mode,
        );

        {
            let state2 = state.clone();
            appearance.connect_notify_local(Some("selected"), move |r, _| {
                let a = match r.selected() {
                    1 => Appearance::Light,
                    2 => Appearance::Dark,
                    _ => Appearance::System,
                };
                mutate_settings(&state2, |s| s.appearance = a);
            });
        }
        {
            let state2 = state.clone();
            commitment.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.commitment_mode = r.is_active());
            });
        }
        group.add(&appearance);
        group.add(&commitment);
        more_box.append(&group);

        let launcher_group = adw::PreferencesGroup::new();
        launcher_group.set_title("Desktop &amp; Startup");
        let autostart = switch_row("Launch at login", s.launcher.launch_at_login);
        let show_win = switch_row("Show window at launch", s.launcher.show_window_at_launch);
        let reset_launch = switch_row("Reset cycle at launch", s.launcher.reset_cycle_at_launch);
        let start_launch = switch_row("Start timer at launch", s.launcher.start_timer_at_launch);
        let hide_on_start =
            switch_row("Hide window when Hourglass starts", s.launcher.hide_window_on_start);
        let fullscreen_break =
            switch_row("Fullscreen window at start of break", s.launcher.fullscreen_break);

        {
            let state2 = state.clone();
            autostart.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.launcher.launch_at_login = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            show_win.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.launcher.show_window_at_launch = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            reset_launch.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.launcher.reset_cycle_at_launch = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            start_launch.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.launcher.start_timer_at_launch = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            hide_on_start.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.launcher.hide_window_on_start = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            fullscreen_break.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.launcher.fullscreen_break = r.is_active());
            });
        }
        for r in [
            &autostart,
            &show_win,
            &reset_launch,
            &start_launch,
            &hide_on_start,
            &fullscreen_break,
        ] {
            launcher_group.add(r);
        }
        more_box.append(&launcher_group);

        let tray_group = adw::PreferencesGroup::new();
        tray_group.set_title("System Tray");
        let tray_style = adw::ComboRow::new();
        tray_style.set_title("Icon style");
        tray_style.set_model(Some(&gtk::StringList::new(&[
            "Default", "Classic", "Solid", "Circular", "Progress bar",
        ])));
        tray_style.set_selected(match s.tray.icon_style {
            IconStyle::Default => 0,
            IconStyle::Classic => 1,
            IconStyle::Solid => 2,
            IconStyle::Circular => 3,
            IconStyle::ProgressBar => 4,
        });
        let tray_title = switch_row("Show session title in tray", s.tray.show_title_in_tray);
        let tray_break = switch_row("Colored icon during break", s.tray.colored_break_icon);

        {
            let state2 = state.clone();
            tray_style.connect_notify_local(Some("selected"), move |r, _| {
                let style = match r.selected() {
                    1 => IconStyle::Classic,
                    2 => IconStyle::Solid,
                    3 => IconStyle::Circular,
                    4 => IconStyle::ProgressBar,
                    _ => IconStyle::Default,
                };
                mutate_settings(&state2, |s| s.tray.icon_style = style);
            });
        }
        {
            let state2 = state.clone();
            tray_title.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.tray.show_title_in_tray = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            tray_break.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.tray.colored_break_icon = r.is_active());
            });
        }
        tray_group.add(&tray_style);
        tray_group.add(&tray_title);
        tray_group.add(&tray_break);
        more_box.append(&tray_group);

        // Blocking (§7).
        let block_group = adw::PreferencesGroup::new();
        block_group.set_title("Website Blocking");
        block_group.set_description(Some(
            "Active only while an Hourglass session is running. Uses the hourglass-blocker helper when deployed.",
        ));
        let blocker = switch_row("Block distracting sites during Hourglasses", s.blocker.enabled);
        let mode = adw::ComboRow::new();
        mode.set_title("Mode");
        mode.set_model(Some(&gtk::StringList::new(&["Block list", "Allow list"])));
        mode.set_selected(match s.blocker.mode {
            BlockerMode::Block => 0,
            BlockerMode::Allow => 1,
        });

        let sites = gtk::TextView::new();
        sites.set_top_margin(8);
        sites.set_bottom_margin(8);
        sites.set_left_margin(10);
        sites.set_right_margin(10);
        sites.set_wrap_mode(gtk::WrapMode::WordChar);
        sites.set_monospace(true);
        sites.buffer().set_text(&s.blocker.sites.join("\n"));

        let sites_frame = gtk::Frame::new(None);
        let sites_scroll = gtk::ScrolledWindow::new();
        sites_scroll.set_min_content_height(140);
        sites_scroll.set_child(Some(&sites));
        sites_frame.set_child(Some(&sites_scroll));

        let sites_group = adw::PreferencesGroup::new();
        sites_group.set_title("Site Rules");
        sites_group.set_description(Some(
            "One per line (e.g. youtube.com or reddit.com; prefix `*` for exact URL match).",
        ));
        sites_group.add(&sites_frame);

        {
            let state2 = state.clone();
            blocker.connect_notify_local(Some("active"), move |r, _| {
                mutate_settings(&state2, |s| s.blocker.enabled = r.is_active());
            });
        }
        {
            let state2 = state.clone();
            mode.connect_notify_local(Some("selected"), move |r, _| {
                let m = if r.selected() == 1 { BlockerMode::Allow } else { BlockerMode::Block };
                mutate_settings(&state2, |s| s.blocker.mode = m);
            });
        }
        {
            let state2 = state.clone();
            sites.buffer().connect_changed(move |buf| {
                let (start, end) = buf.bounds();
                let list: Vec<String> = buf
                    .text(&start, &end, false)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect();
                mutate_settings(&state2, move |s| s.blocker.sites = list);
            });
        }
        block_group.add(&blocker);
        block_group.add(&mode);
        more_box.append(&block_group);
        more_box.append(&sites_group);

        // ---- Pages stack + assembly ----
        let pages = gtk::Stack::new();
        pages.set_transition_type(gtk::StackTransitionType::SlideLeftRight);
        pages.set_transition_duration(150);
        pages.set_vexpand(true);
        pages.add_named(&page_scrolled(&timer_box), Some("timer"));
        pages.add_named(&page_scrolled(&tags_host_group), Some("tags"));
        pages.add_named(&page_scrolled(&alerts_box), Some("alerts"));
        pages.add_named(&page_scrolled(&more_box), Some("more"));

        let nav = bottom_nav("settings");

        let inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
        inner.set_margin_top(14);
        inner.set_margin_start(18);
        inner.set_margin_end(18);
        inner.set_vexpand(true);
        inner.set_hexpand(true);
        inner.append(&title);
        inner.append(&seg);
        inner.append(&pages);
        inner.append(&nav);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_size_request(380, 520);
        root.append(&inner);

        let view = Rc::new(Self {
            root,
            win,
            pages,
            page_btns: [p_timer, p_tags, p_alerts, p_more],
            preset_banner,
            tags_list,
        });

        for (i, btn) in view.page_btns.iter().enumerate() {
            let view2 = view.clone();
            btn.connect_toggled(clone!(#[strong] view2, move |b| {
                if b.is_active() {
                    view2.pages.set_visible_child_name(match i {
                        1 => "tags",
                        2 => "alerts",
                        3 => "more",
                        _ => "timer",
                    });
                }
            }));
        }

        {
            let view2 = view.clone();
            let state2 = state.clone();
            add_tag_btn.connect_clicked(move |_| {
                open_tag_editor(&view2, None, &state2);
            });
        }
        view.rebuild_tags_list(state);
        view
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// Show a page (`timer` | `tags` | `alerts` | `more`) and refresh the
    /// preset banner (the active tag may have changed since the last visit).
    pub fn show_page(self: &Rc<Self>, name: &str, state: &SharedApp) {
        let idx = match name {
            "tags" => 1,
            "alerts" => 2,
            "more" => 3,
            _ => 0,
        };
        self.page_btns[idx].set_active(true);
        self.pages.set_visible_child_name(match idx {
            1 => "tags",
            2 => "alerts",
            3 => "more",
            _ => "timer",
        });
        self.preset_banner.set_visible(state.lock().expect("app lock").preset_active());
        if idx == 1 {
            self.rebuild_tags_list(state);
        }
    }

    fn rebuild_tags_list(self: &Rc<Self>, state: &SharedApp) {
        let list = self.tags_list.clone();
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        let tags = state.lock().expect("app lock").store.tags().unwrap_or_default();
        let view = self.clone();

        let count = tags.len();
        for (idx, tag) in tags.iter().cloned().enumerate() {
            let row = adw::ActionRow::new();
            row.set_title(&tag.title);
            if let Some(p) = &tag.preset {
                row.set_subtitle(&format!(
                    "Preset: {}m / {}m / {}m · {} per cycle",
                    p.hourglass_minutes, p.short_break_minutes, p.long_break_minutes, p.cycle_length
                ));
            } else {
                row.set_subtitle("Uses default session settings");
            }

            if idx > 0 {
                let up_btn = gtk::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("flat");
                up_btn.set_valign(gtk::Align::Center);
                up_btn.set_tooltip_text(Some("Move up"));
                let state2 = state.clone();
                let all_ids: Vec<Uuid> = tags.iter().map(|t| t.id).collect();
                let view2 = view.clone();
                up_btn.connect_clicked(move |_| {
                    let mut ids = all_ids.clone();
                    ids.swap(idx, idx - 1);
                    let _ = state2.lock().expect("app lock").store.reorder_tags(&ids);
                    view2.rebuild_tags_list(&state2);
                });
                row.add_suffix(&up_btn);
            }

            if idx + 1 < count {
                let down_btn = gtk::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("flat");
                down_btn.set_valign(gtk::Align::Center);
                down_btn.set_tooltip_text(Some("Move down"));
                let state2 = state.clone();
                let all_ids: Vec<Uuid> = tags.iter().map(|t| t.id).collect();
                let view2 = view.clone();
                down_btn.connect_clicked(move |_| {
                    let mut ids = all_ids.clone();
                    ids.swap(idx, idx + 1);
                    let _ = state2.lock().expect("app lock").store.reorder_tags(&ids);
                    view2.rebuild_tags_list(&state2);
                });
                row.add_suffix(&down_btn);
            }

            let edit_btn = gtk::Button::with_label("Edit");
            edit_btn.add_css_class("flat");
            edit_btn.set_valign(gtk::Align::Center);
            {
                let state2 = state.clone();
                let tag_c = tag.clone();
                let view2 = view.clone();
                edit_btn.connect_clicked(move |_| {
                    open_tag_editor(&view2, Some(tag_c.clone()), &state2);
                });
            }
            row.add_suffix(&edit_btn);

            let del_btn = gtk::Button::from_icon_name("user-trash-symbolic");
            del_btn.add_css_class("flat");
            del_btn.set_valign(gtk::Align::Center);
            del_btn.set_tooltip_text(Some("Delete tag"));
            {
                let state2 = state.clone();
                let id_str = tag.id.to_string();
                let tag_title = tag.title.clone();
                let view2 = view.clone();
                del_btn.connect_clicked(move |_| {
                    {
                        let mut app = state2.lock().expect("app lock");
                        let _ = app.store.delete_tag(&id_str);
                        if app.engine.tag() == tag_title {
                            let _ = app.select_tag("");
                        }
                    }
                    view2.rebuild_tags_list(&state2);
                });
            }
            row.add_suffix(&del_btn);

            list.append(&row);
        }
    }
}

fn open_tag_editor(
    view: &Rc<SettingsView>,
    existing: Option<Tag>,
    state: &SharedApp,
) {
    let dlg = adw::Dialog::new();
    dlg.set_title(if existing.is_some() { "Edit Tag" } else { "Add Tag" });
    dlg.set_content_width(340);

    let base_settings = settings_of(state);
    let init_preset = existing.as_ref().and_then(|t| t.preset.clone());

    let group = adw::PreferencesGroup::new();
    let title_row = adw::EntryRow::new();
    title_row.set_title("Title");
    if let Some(t) = &existing {
        title_row.set_text(&t.title);
    }

    let color_row = adw::EntryRow::new();
    color_row.set_title("Color (#RRGGBB)");
    color_row.set_text(existing.as_ref().map(|t| t.color.as_str()).unwrap_or("#3584e4"));

    let use_preset = switch_row("Use custom preset", init_preset.is_some());
    group.add(&title_row);
    group.add(&color_row);
    group.add(&use_preset);

    let preset_group = adw::PreferencesGroup::new();
    preset_group.set_title("Preset Settings");
    preset_group.set_visible(init_preset.is_some());

    let p_hg = spin_row(
        "Hourglass (min)",
        init_preset.as_ref().map(|p| p.hourglass_minutes).unwrap_or(base_settings.hourglass_minutes),
        1.0,
        90.0,
        1.0,
    );
    let p_short = spin_row(
        "Short break (min)",
        init_preset
            .as_ref()
            .map(|p| p.short_break_minutes)
            .unwrap_or(base_settings.short_break_minutes),
        1.0,
        90.0,
        1.0,
    );
    let p_long = spin_row(
        "Long break (min)",
        init_preset
            .as_ref()
            .map(|p| p.long_break_minutes)
            .unwrap_or(base_settings.long_break_minutes),
        1.0,
        90.0,
        1.0,
    );
    let p_cycle = spin_row(
        "Cycle length",
        init_preset.as_ref().map(|p| p.cycle_length).unwrap_or(base_settings.cycle_length),
        1.0,
        10.0,
        1.0,
    );
    let p_ab = switch_row(
        "Auto-start breaks",
        init_preset.as_ref().map(|p| p.auto_start_breaks).unwrap_or(base_settings.auto_start_breaks),
    );
    let p_ah = switch_row(
        "Auto-start hourglasses",
        init_preset
            .as_ref()
            .map(|p| p.auto_start_hourglasses)
            .unwrap_or(base_settings.auto_start_hourglasses),
    );
    for r in [&p_hg, &p_short, &p_long, &p_cycle] {
        preset_group.add(r);
    }
    preset_group.add(&p_ab);
    preset_group.add(&p_ah);

    {
        let pg = preset_group.clone();
        use_preset.connect_notify_local(Some("active"), move |sw, _| {
            pg.set_visible(sw.is_active());
        });
    }

    let save_btn = gtk::Button::with_label("Save");
    save_btn.add_css_class("suggested-action");
    save_btn.add_css_class("pill");
    save_btn.set_halign(gtk::Align::End);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(12);
    content.set_margin_bottom(16);
    content.set_margin_start(16);
    content.set_margin_end(16);
    content.append(&group);
    content.append(&preset_group);
    content.append(&save_btn);
    dlg.set_child(Some(&content));

    save_btn.connect_clicked(clone!(
        #[weak] dlg,
        #[weak] title_row,
        #[weak] color_row,
        #[weak] use_preset,
        #[weak] p_hg,
        #[weak] p_short,
        #[weak] p_long,
        #[weak] p_cycle,
        #[weak] p_ab,
        #[weak] p_ah,
        #[strong] view,
        #[strong] state,
        #[strong] existing,
        move |_| {
            let title = title_row.text().trim().to_string();
            if title.is_empty() || title.as_str() == "Untagged" {
                return;
            }
            let color = {
                let c = color_row.text().trim().to_string();
                if c.is_empty() { "#3584e4".to_string() } else { c }
            };
            let preset = use_preset.is_active().then(|| Preset {
                hourglass_minutes: p_hg.value() as u32,
                short_break_minutes: p_short.value() as u32,
                long_break_minutes: p_long.value() as u32,
                cycle_length: p_cycle.value() as u32,
                auto_start_breaks: p_ab.is_active(),
                auto_start_hourglasses: p_ah.is_active(),
            });
            {
                let mut app = state.lock().expect("app lock");
                let next_order = app.store.tags().map(|t| t.len() as i64).unwrap_or(0);
                let tag = Tag {
                    id: existing.as_ref().map(|t| t.id).unwrap_or_else(Uuid::new_v4),
                    title: title.clone(),
                    color,
                    order: existing.as_ref().map(|t| t.order).unwrap_or(next_order),
                    preset,
                };
                if let Err(e) = app.store.insert_tag(&tag) {
                    eprintln!("hourglass: tag save failed: {e}");
                    return;
                }
                if app.engine.tag() == title {
                    let _ = app.select_tag(&title);
                }
            }
            view.rebuild_tags_list(&state);
            dlg.close();
        }
    ));

    dlg.present(Some(&view.win));
}
