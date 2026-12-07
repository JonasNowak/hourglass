//! Statistics view (§8): embedded in the main window card — `[ D | W | M | Y ]`
//! period navigation with `< date range >` offset stepping, stadium bar chart,
//! `Hourglasses` / `Breaks` breakdown rows, tag filter (§8.4), session list
//! with details/delete, manual session add, incomplete toggle, CSV/text/ICS
//! export (§8.6, §9), and reset.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::cairo;
use gtk::glib::clone;
use gtk::{gio, glib};
use uuid::Uuid;

use super::{bottom_nav, segmented, SharedApp};
use crate::app::{tz_offset, unix_now};
use hourglass_core::phase::Phase;
use hourglass_core::stats::{
    export_csv, export_ics, export_text, period_summary, streak, Period, SessionRecord,
};
use hourglass_core::time::{civil_from_days, days_from_civil};

pub struct StatsView {
    root: gtk::Box,
    win: gtk::Window,
    chart: gtk::DrawingArea,
    axis: gtk::Box,
    bars: RefCell<Vec<(String, u64)>>,
    headline: gtk::Label,
    range_label: gtk::Label,
    next_btn: gtk::Button,
    period_btns: [gtk::ToggleButton; 4],
    period: Cell<Period>,
    offset: Cell<i32>,
    tag: RefCell<Option<String>>,
    incomplete: Cell<bool>,
    hg_started: gtk::Label,
    hg_completed: gtk::Label,
    hg_minutes: gtk::Label,
    hg_streak: gtk::Label,
    hg_best: gtk::Label,
    br_started: gtk::Label,
    br_completed: gtk::Label,
    br_minutes: gtk::Label,
    list: gtk::ListBox,
}

impl StatsView {
    pub fn new(parent: &impl IsA<gtk::Window>, state: &SharedApp) -> Rc<Self> {
        let win: gtk::Window = parent.clone().upcast();

        // Header: title + overflow menu.
        let title = gtk::Label::new(Some("Statistics"));
        title.add_css_class("hg-view-title");
        title.set_hexpand(true);
        title.set_halign(gtk::Align::Start);

        let tag_submenu = gio::Menu::new();
        let menu = gio::Menu::new();
        menu.append(Some("Add Completed Session…"), Some("stats.add-session"));
        menu.append_submenu(Some("Filter by Tag"), &tag_submenu);
        menu.append(Some("Show Incomplete"), Some("stats.show-incomplete"));
        let exports = gio::Menu::new();
        exports.append(Some("Export CSV…"), Some("stats.export-csv"));
        exports.append(Some("Export Text Timesheet…"), Some("stats.export-text"));
        exports.append(Some("Export Calendar (ICS)…"), Some("stats.export-ics"));
        menu.append_section(None, &exports);
        menu.append(Some("Reset Statistics"), Some("stats.reset"));

        let menu_btn = gtk::MenuButton::new();
        menu_btn.set_icon_name("hg-more-symbolic");
        menu_btn.set_tooltip_text(Some("More"));
        menu_btn.add_css_class("flat");
        menu_btn.set_menu_model(Some(&menu));

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.append(&title);
        header.append(&menu_btn);

        // Period segmented bar.
        let (seg, btns) = segmented(&["D", "W", "M", "Y"]);
        let [d, w, m, y] = [btns[0].clone(), btns[1].clone(), btns[2].clone(), btns[3].clone()];
        d.set_active(true);

        // Headline + date-range stepper.
        let headline = gtk::Label::new(Some("0 Hourglasses"));
        headline.add_css_class("hg-headline");
        let range_label = gtk::Label::new(Some(""));
        range_label.add_css_class("hg-range-label");

        let prev_btn = gtk::Button::from_icon_name("go-previous-symbolic");
        prev_btn.add_css_class("flat");
        prev_btn.add_css_class("circular");
        prev_btn.set_tooltip_text(Some("Previous period"));
        let next_btn = gtk::Button::from_icon_name("go-next-symbolic");
        next_btn.add_css_class("flat");
        next_btn.add_css_class("circular");
        next_btn.set_tooltip_text(Some("Next period"));

        let range_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        range_row.set_halign(gtk::Align::Center);
        range_row.append(&prev_btn);
        range_row.append(&range_label);
        range_row.append(&next_btn);

        // Stadium bar chart + axis labels.
        let chart = gtk::DrawingArea::new();
        chart.set_content_height(150);
        chart.set_hexpand(true);
        chart.add_css_class("hg-accent-probe");
        let axis = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        axis.set_homogeneous(true);
        axis.set_hexpand(true);

        // Summary sections (streak rows only on Hourglasses).
        let (hg_rows, hg_started, hg_completed, hg_minutes, hg_streak, hg_best) =
            summary_section("Hourglasses", true);
        let (br_rows, br_started, br_completed, br_minutes, _, _) =
            summary_section("Breaks", false);

        // Session list.
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("boxed-list");

        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.set_margin_top(4);
        body.append(&hg_rows);
        body.append(&br_rows);
        body.append(&list);
        let body_scroll = gtk::ScrolledWindow::new();
        body_scroll.set_vexpand(true);
        body_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        body_scroll.set_child(Some(&body));

        let nav = bottom_nav("stats");

        let inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
        inner.set_margin_top(14);
        inner.set_margin_start(18);
        inner.set_margin_end(18);
        inner.set_vexpand(true);
        inner.set_hexpand(true);
        inner.append(&header);
        inner.append(&seg);
        inner.append(&headline);
        inner.append(&range_row);
        inner.append(&chart);
        inner.append(&axis);
        inner.append(&body_scroll);
        inner.append(&nav);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_size_request(380, 560);
        root.append(&inner);

        let view = Rc::new(Self {
            root,
            win,
            chart,
            axis,
            bars: RefCell::new(Vec::new()),
            headline,
            range_label,
            next_btn,
            period_btns: [d, w, m, y],
            period: Cell::new(Period::Day),
            offset: Cell::new(0),
            tag: RefCell::new(None),
            incomplete: Cell::new(false),
            hg_started,
            hg_completed,
            hg_minutes,
            hg_streak,
            hg_best,
            br_started,
            br_completed,
            br_minutes,
            list,
        });

        // Chart painter.
        {
            let view_w = Rc::downgrade(&view);
            view.chart.set_draw_func(move |area, cr: &cairo::Context, w, h| {
                if let Some(v) = view_w.upgrade() {
                    draw_bars(area, cr, w, h, &v.bars.borrow());
                }
            });
        }

        // Scoped actions.
        let actions = gio::SimpleActionGroup::new();
        {
            let act = gio::SimpleAction::new("add-session", None);
            let view2 = view.clone();
            let state2 = state.clone();
            act.connect_activate(clone!(#[strong] view2, #[strong] state2, move |_, _| {
                add_session_dialog(&view2.win, &state2, &view2);
            }));
            actions.add_action(&act);
        }
        {
            let act = gio::SimpleAction::new("reset", None);
            let view2 = view.clone();
            let state2 = state.clone();
            act.connect_activate(clone!(#[strong] view2, #[strong] state2, move |_, _| {
                confirm_reset(&view2.win, &state2, &view2);
            }));
            actions.add_action(&act);
        }
        for name in ["export-csv", "export-text", "export-ics"] {
            let act = gio::SimpleAction::new(name, None);
            let view2 = view.clone();
            let state2 = state.clone();
            act.connect_activate(clone!(#[strong] view2, #[strong] state2, move |_, _| {
                view2.export(&state2, name);
            }));
            actions.add_action(&act);
        }
        {
            let act = gio::SimpleAction::new_stateful("show-incomplete", None, &false.to_variant());
            let view2 = view.clone();
            let state2 = state.clone();
            act.connect_activate(clone!(#[strong] view2, #[strong] state2, move |a, _| {
                let next = !a.state().and_then(|s| bool::from_variant(&s)).unwrap_or(false);
                a.set_state(&next.to_variant());
                view2.incomplete.set(next);
                view2.refresh(&state2);
            }));
            actions.add_action(&act);
        }
        {
            let act = gio::SimpleAction::new("filter-tag", Some(&String::static_variant_type()));
            let view2 = view.clone();
            let state2 = state.clone();
            act.connect_activate(clone!(#[strong] view2, #[strong] state2, move |_, param| {
                let tag = param
                    .and_then(|p| p.str())
                    .map(str::to_string)
                    .filter(|t| !t.is_empty());
                *view2.tag.borrow_mut() = tag;
                view2.refresh(&state2);
            }));
            actions.add_action(&act);
        }
        view.root.insert_action_group("stats", Some(&actions));

        // Rebuild the tag submenu each time the menu opens (tags may change).
        {
            let view2 = view.clone();
            let state2 = state.clone();
            let tag_menu2 = tag_submenu.clone();
            menu_btn.connect_notify_local(Some("active"), move |mb, _| {
                if mb.is_active() {
                    view2.rebuild_tag_menu(&tag_menu2, &state2);
                }
            });
        }
        view.rebuild_tag_menu(&tag_submenu, state);

        // Period switching.
        for (i, btn) in view.period_btns.iter().enumerate() {
            let view2 = view.clone();
            let state2 = state.clone();
            btn.connect_toggled(clone!(#[strong] view2, #[strong] state2, move |b| {
                if !b.is_active() {
                    return;
                }
                view2.period.set(match i {
                    1 => Period::Week,
                    2 => Period::Month,
                    3 => Period::Year,
                    _ => Period::Day,
                });
                view2.offset.set(0);
                view2.refresh(&state2);
            }));
        }
        {
            let view2 = view.clone();
            let state2 = state.clone();
            prev_btn.connect_clicked(clone!(#[strong] view2, #[strong] state2, move |_| {
                view2.offset.set(view2.offset.get() - 1);
                view2.refresh(&state2);
            }));
        }
        {
            let view2 = view.clone();
            let state2 = state.clone();
            view.next_btn.connect_clicked(clone!(#[strong] view2, #[strong] state2, move |_| {
                view2.offset.set(view2.offset.get() + 1);
                view2.refresh(&state2);
            }));
        }

        view.refresh(state);
        view
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn show_period(self: &Rc<Self>, idx: usize, state: &SharedApp) {
        if let Some(btn) = self.period_btns.get(idx) {
            btn.set_active(true);
        }
        self.refresh(state);
    }

    fn rebuild_tag_menu(&self, tag_submenu: &gio::Menu, state: &SharedApp) {
        while tag_submenu.n_items() > 0 {
            tag_submenu.remove(0);
        }
        let all = gio::MenuItem::new(Some("All tags"), None);
        all.set_action_and_target_value(Some("stats.filter-tag"), Some(&"".to_variant()));
        tag_submenu.append_item(&all);
        if let Ok(tags) = state.lock().expect("app lock").store.tags() {
            for t in tags {
                let item = gio::MenuItem::new(Some(&t.title), None);
                item.set_action_and_target_value(Some("stats.filter-tag"), Some(&t.title.to_variant()));
                tag_submenu.append_item(&item);
            }
        }
    }

    fn tag_filtered(&self, state: &SharedApp) -> Vec<SessionRecord> {
        let records = state.lock().expect("app lock").store.sessions(true).unwrap_or_default();
        match &*self.tag.borrow() {
            Some(tag) => records.into_iter().filter(|r| &r.tag == tag).collect(),
            None => records,
        }
    }

    fn export(self: &Rc<Self>, state: &SharedApp, kind: &str) {
        let records = self.tag_filtered(state);
        let (body, ext) = match kind {
            "export-csv" => (export_csv(&records), "csv"),
            "export-text" => (export_text(&records, tz_offset()), "txt"),
            _ => (export_ics(&records), "ics"),
        };
        let dialog = gtk::FileDialog::new();
        dialog.set_initial_name(Some(&format!("hourglass.{ext}")));
        let win = self.win.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(file) = dialog.save_future(Some(&win)).await {
                if let Some(path) = file.path() {
                    if let Err(e) = std::fs::write(&path, &body) {
                        eprintln!("hourglass: export failed: {e}");
                    }
                }
            }
        });
    }

    pub fn refresh(self: &Rc<Self>, state: &SharedApp) {
        let period = self.period.get();
        let now = unix_now();
        let tz = tz_offset();
        let (summary, streak_val, records) = {
            let filtered = self.tag_filtered(state);
            let summary = period_summary(&filtered, period, self.offset.get(), tz, now);
            let streak_val = streak(&filtered, tz, now);
            let mut shown: Vec<SessionRecord> = filtered
                .into_iter()
                .filter(|r| self.incomplete.get() || r.completed)
                .collect();
            shown.reverse();
            (summary, streak_val, shown)
        };

        // Headline + range stepper.
        let n = summary.hourglasses_completed;
        self.headline.set_text(&if n == 1 {
            "1 Hourglass".to_string()
        } else {
            format!("{n} Hourglasses")
        });
        self.range_label.set_text(&summary.label);
        self.next_btn.set_sensitive(self.offset.get() < 0);

        // Chart + axis labels.
        *self.bars.borrow_mut() = summary.buckets.clone();
        self.chart.queue_draw();
        while let Some(child) = self.axis.first_child() {
            self.axis.remove(&child);
        }
        for (label, _) in &summary.buckets {
            let l = gtk::Label::new(Some(label));
            l.add_css_class("hg-axis-label");
            self.axis.append(&l);
        }

        // Breakdown rows.
        self.hg_started.set_text(&summary.hourglasses_started.to_string());
        self.hg_completed.set_text(&summary.hourglasses_completed.to_string());
        self.hg_minutes.set_text(&fmt_minutes(summary.hourglass_minutes));
        self.hg_streak.set_text(&fmt_days(streak_val.current));
        self.hg_best.set_text(&fmt_days(streak_val.longest));
        self.br_started.set_text(&summary.breaks_started.to_string());
        self.br_completed.set_text(&summary.breaks_completed.to_string());
        self.br_minutes.set_text(&fmt_minutes(summary.break_minutes));

        // Session history.
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        if records.is_empty() {
            let empty = adw::ActionRow::new();
            empty.set_title("No sessions recorded yet");
            empty.set_subtitle("Complete an Hourglass or use the menu to add one manually.");
            self.list.append(&empty);
            return;
        }
        for r in records.into_iter().take(200) {
            let title = if r.title.is_empty() { r.phase.human().to_string() } else { r.title.clone() };
            let local_start = r.started_at + tz;
            let (y, mo, d) = civil_from_days(local_start.div_euclid(86_400));
            let tod = local_start.rem_euclid(86_400);
            let mut subtitle = format!(
                "{y:04}-{mo:02}-{d:02} {:02}:{:02} · {}m",
                tod / 3600,
                (tod / 60) % 60,
                (r.duration_seconds / 60).max(u32::from(r.duration_seconds > 0))
            );
            if !r.tag.is_empty() {
                subtitle.push_str(&format!(" · {}", r.tag));
            }
            if !r.completed {
                subtitle.push_str(" · incomplete");
            }

            let row = adw::ActionRow::new();
            row.set_title(&title);
            row.set_subtitle(&subtitle);
            row.set_activatable(true);
            {
                let state2 = state.clone();
                let view2 = self.clone();
                let record = r.clone();
                row.connect_activated(move |_| {
                    session_detail_dialog(&record, &state2, &view2);
                });
            }
            self.list.append(&row);
        }
    }
}

fn fmt_minutes(mins: u64) -> String {
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 { format!("{h}h {m:02}m") } else { format!("{m}m") }
}

fn fmt_days(days: u32) -> String {
    if days == 1 { "1 day".to_string() } else { format!("{days} days") }
}

/// One `Hourglasses`/`Breaks` summary section: a bold title plus the
/// Started / Completed / Minutes rows (and the two streak rows when `streaks`).
fn summary_section(
    name: &str,
    streaks: bool,
) -> (gtk::Box, gtk::Label, gtk::Label, gtk::Label, gtk::Label, gtk::Label) {
    let title = gtk::Label::new(Some(name));
    title.add_css_class("hg-stat-section-title");
    title.set_halign(gtk::Align::Start);

    let (r1, started) = summary_row("Started");
    let (r2, completed) = summary_row("Completed");
    let (r3, minutes) = summary_row("Minutes");
    let (r4, streak) = summary_row("Current Streak");
    let (r5, best) = summary_row("Best Streak");

    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 4);
    box_.append(&title);
    box_.append(&r1);
    box_.append(&r2);
    box_.append(&r3);
    if streaks {
        box_.append(&r4);
        box_.append(&r5);
    }
    (box_, started, completed, minutes, streak, best)
}

fn summary_row(caption: &str) -> (gtk::Box, gtk::Label) {
    let cap = gtk::Label::new(Some(caption));
    cap.add_css_class("hg-summary-row");
    cap.set_halign(gtk::Align::Start);
    cap.set_hexpand(true);
    let val = gtk::Label::new(Some("0"));
    val.add_css_class("hg-summary-value");
    val.set_halign(gtk::Align::End);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&cap);
    row.append(&val);
    (row, val)
}

/// Flow-style stadium bars: full-height pill tracks at 12% accent plus a
/// bottom-aligned accent stadium fill per bucket.
fn draw_bars(area: &gtk::DrawingArea, cr: &cairo::Context, w: i32, h: i32, bars: &[(String, u64)]) {
    if bars.is_empty() || w < 20 || h < 20 {
        return;
    }
    let c = area.color();
    let (r, g, b, base) = (c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);

    let n = bars.len() as f64;
    let slot = w as f64 / n;
    let bar_w = (slot * 0.55).clamp(10.0, 44.0);
    let radius = bar_w * 0.5;
    let max = bars.iter().map(|(_, v)| *v).max().unwrap_or(1).max(1) as f64;
    let track_h = h as f64;

    for (i, (_, val)) in bars.iter().enumerate() {
        let x = (i as f64 + 0.5) * slot - bar_w * 0.5;
        cr.set_source_rgba(r, g, b, base * 0.12);
        stadium(cr, x, 0.0, bar_w, track_h, radius);
        let _ = cr.fill();
        if *val > 0 {
            let bh = ((*val as f64 / max) * track_h).max(bar_w.min(track_h));
            cr.set_source_rgba(r, g, b, base);
            stadium(cr, x, track_h - bh, bar_w, bh, radius);
            let _ = cr.fill();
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

fn session_detail_dialog(record: &SessionRecord, state: &SharedApp, view: &Rc<StatsView>) {
    let dlg = adw::Dialog::new();
    dlg.set_title("Session Details");
    dlg.set_content_width(340);

    let tz = tz_offset();
    let fmt_local = |secs: i64| {
        let loc = secs + tz;
        let (y, m, d) = civil_from_days(loc.div_euclid(86_400));
        let tod = loc.rem_euclid(86_400);
        format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", tod / 3600, (tod / 60) % 60, tod % 60)
    };

    let group = adw::PreferencesGroup::new();
    let rows = [
        ("Phase", record.phase.human().to_string()),
        ("Title", if record.title.is_empty() { "—".into() } else { record.title.clone() }),
        ("Tag", if record.tag.is_empty() { "—".into() } else { record.tag.clone() }),
        ("Started", fmt_local(record.started_at)),
        ("Ended", fmt_local(record.ended_at)),
        ("Duration", format!("{}m {}s", record.duration_seconds / 60, record.duration_seconds % 60)),
        ("Completed", if record.completed { "Yes".into() } else { "No".into() }),
    ];
    for (k, v) in rows {
        let r = adw::ActionRow::new();
        r.set_title(k);
        let lbl = gtk::Label::new(Some(&v));
        lbl.add_css_class("dim-label");
        r.add_suffix(&lbl);
        group.add(&r);
    }

    let delete = gtk::Button::with_label("Delete Session");
    delete.add_css_class("destructive-action");
    delete.add_css_class("pill");
    delete.set_halign(gtk::Align::End);
    {
        let state2 = state.clone();
        let view2 = view.clone();
        let id = record.id.to_string();
        let dlg2 = dlg.clone();
        delete.connect_clicked(clone!(#[weak] dlg2, move |_| {
            {
                let app = state2.lock().expect("app lock");
                let _ = app.store.delete_session(&id);
            }
            view2.refresh(&state2);
            dlg2.close();
        }));
    }

    let col = gtk::Box::new(gtk::Orientation::Vertical, 16);
    col.set_margin_top(12);
    col.set_margin_bottom(16);
    col.set_margin_start(16);
    col.set_margin_end(16);
    col.append(&group);
    col.append(&delete);

    dlg.set_child(Some(&col));
    dlg.present(Some(&view.win));
}

fn add_session_dialog(win: &impl IsA<gtk::Widget>, state: &SharedApp, view: &Rc<StatsView>) {
    let dlg = adw::Dialog::new();
    dlg.set_title("Add Completed Session");
    dlg.set_content_width(340);

    let now_local = unix_now() + tz_offset();
    let (cy, cm, cd) = civil_from_days(now_local.div_euclid(86_400));
    let tod = now_local.rem_euclid(86_400);
    let default_mins = state.lock().expect("app lock").engine.settings().hourglass_minutes;

    let group = adw::PreferencesGroup::new();
    let date = adw::EntryRow::new();
    date.set_title("Date (YYYY-MM-DD)");
    date.set_text(&format!("{cy:04}-{cm:02}-{cd:02}"));

    let time = adw::EntryRow::new();
    time.set_title("Start time (HH:MM)");
    time.set_text(&format!("{:02}:{:02}", tod / 3600, (tod / 60) % 60));

    let minutes = adw::SpinRow::with_range(1.0, 600.0, 5.0);
    minutes.set_title("Duration (minutes)");
    minutes.set_value(f64::from(default_mins));

    let title = adw::EntryRow::new();
    title.set_title("Title (optional)");

    let tag = adw::EntryRow::new();
    tag.set_title("Tag (optional)");

    group.add(&date);
    group.add(&time);
    group.add(&minutes);
    group.add(&title);
    group.add(&tag);

    let add = gtk::Button::with_label("Add Session");
    add.add_css_class("suggested-action");
    add.add_css_class("pill");
    add.set_halign(gtk::Align::End);

    let col = gtk::Box::new(gtk::Orientation::Vertical, 16);
    col.set_margin_top(12);
    col.set_margin_bottom(16);
    col.set_margin_start(16);
    col.set_margin_end(16);
    col.append(&group);
    col.append(&add);
    dlg.set_child(Some(&col));

    {
        let state2 = state.clone();
        let view2 = view.clone();
        let dlg2 = dlg.clone();
        add.connect_clicked(clone!(
            #[weak] dlg2,
            #[weak] date,
            #[weak] time,
            #[weak] minutes,
            #[weak] title,
            #[weak] tag,
            move |_| {
                let parse_date = |d: &str| -> Option<i64> {
                    let mut p = d.trim().split('-');
                    let y: i64 = p.next()?.parse().ok()?;
                    let m: u32 = p.next()?.parse().ok()?;
                    let dd: u32 = p.next()?.parse().ok()?;
                    if !(1..=12).contains(&m) || !(1..=31).contains(&dd) {
                        return None;
                    }
                    Some(days_from_civil(y, m, dd) * 86_400)
                };
                let parse_time = |t: &str| -> Option<i64> {
                    let mut p = t.trim().split(':');
                    let h: i64 = p.next()?.parse().ok()?;
                    let mi: i64 = p.next()?.parse().ok()?;
                    if !(0..=23).contains(&h) || !(0..=59).contains(&mi) {
                        return None;
                    }
                    Some(h * 3600 + mi * 60)
                };
                let (Some(d), Some(t)) = (parse_date(&date.text()), parse_time(&time.text())) else {
                    return;
                };
                let tz = tz_offset();
                let start = d + t - tz;
                let secs = (minutes.value() as i64) * 60;
                let rec = SessionRecord {
                    id: Uuid::new_v4(),
                    phase: Phase::Hourglass,
                    title: title.text().trim().to_string(),
                    tag: tag.text().trim().to_string(),
                    started_at: start,
                    ended_at: start + secs,
                    duration_seconds: secs as u32,
                    completed: true,
                };
                {
                    let app = state2.lock().expect("app lock");
                    let _ = app.store.insert_session(&rec);
                }
                view2.refresh(&state2);
                dlg2.close();
            }
        ));
    }
    dlg.present(Some(win));
}

fn confirm_reset(win: &impl IsA<gtk::Widget>, state: &SharedApp, view: &Rc<StatsView>) {
    let dlg = adw::AlertDialog::new(
        Some("Reset statistics?"),
        Some("All session history will be permanently deleted."),
    );
    dlg.add_response("cancel", "Cancel");
    dlg.add_response("reset", "Reset");
    dlg.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
    let state2 = state.clone();
    let view2 = view.clone();
    dlg.connect_response(None, move |_dlg, resp| {
        if resp == "reset" {
            {
                let app = state2.lock().expect("app lock");
                let _ = app.store.delete_all_sessions();
            }
            view2.refresh(&state2);
        }
    });
    dlg.present(Some(win));
}
