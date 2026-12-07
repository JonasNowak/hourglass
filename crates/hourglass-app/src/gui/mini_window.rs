//! Mini window (§5.5): the compact pill as a separate `Hourglass Mini` window
//! (176×72) mirroring the in-window compact pill: click to toggle start/pause,
//! double-click or the hover button to expand into the main card. Mango
//! matches all Hourglass windows by `app_id` in `config.conf`.

use gtk::glib::{self, clone};
use gtk::prelude::*;

use super::{fmt_time, run_cmd, snapshot, SharedApp, SHOW_REQUESTED};
use hourglass_core::phase::SessionState;

pub struct MiniWindow {
    win: gtk::Window,
    time_label: gtk::Label,
}

impl MiniWindow {
    pub fn new(app: &adw::Application, state: &SharedApp) -> Self {
        let win = gtk::Window::new();
        win.set_application(Some(app));
        win.set_title(Some("Hourglass Mini"));
        win.set_default_size(176, 72);
        win.set_resizable(false);
        win.set_decorated(false);
        win.set_hide_on_close(true);
        win.add_css_class("hg-window");

        let time_label = gtk::Label::new(Some("25:00"));
        time_label.add_css_class("hg-pill-digits");
        time_label.set_halign(gtk::Align::Center);
        time_label.set_valign(gtk::Align::Center);
        time_label.set_hexpand(true);
        time_label.set_vexpand(true);
        time_label.set_tooltip_text(Some("Click to start or pause · double-click to expand"));

        let expand_btn = gtk::Button::from_icon_name("view-fullscreen-symbolic");
        expand_btn.add_css_class("flat");
        expand_btn.add_css_class("circular");
        expand_btn.set_tooltip_text(Some("Expand"));
        expand_btn.set_valign(gtk::Align::Center);
        expand_btn.set_halign(gtk::Align::End);
        expand_btn.set_margin_end(4);

        let hover_rev = gtk::Revealer::new();
        hover_rev.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        hover_rev.set_transition_duration(120);
        hover_rev.set_valign(gtk::Align::Center);
        hover_rev.set_halign(gtk::Align::End);
        hover_rev.set_child(Some(&expand_btn));

        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&time_label));
        overlay.add_overlay(&hover_rev);

        let pill = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pill.add_css_class("hg-mini-pill");
        pill.append(&overlay);

        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&pill));
        win.set_child(Some(&handle));

        win.connect_close_request(|w| {
            w.set_visible(false);
            glib::Propagation::Stop
        });

        // Click toggles; double-click or right-click expands into the card.
        {
            let click = gtk::GestureClick::new();
            let state2 = state.clone();
            let win2 = win.clone();
            click.set_button(1);
            click.connect_pressed(clone!(#[strong] state2, move |_, n_press, _, _| {
                if n_press == 2 {
                    win2.set_visible(false);
                    SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                } else {
                    let s = snapshot(&state2);
                    if s.commitment_locked {
                        return;
                    }
                    let running = s.state == SessionState::Running;
                    run_cmd(&state2, false, move |e, now| if running {
                        e.pause(now)
                    } else {
                        e.start(now)
                    });
                }
            }));
            pill.add_controller(click);
        }
        {
            let right = gtk::GestureClick::new();
            let win2 = win.clone();
            right.set_button(3);
            right.connect_pressed(move |_, _, _, _| {
                win2.set_visible(false);
                SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            pill.add_controller(right);
        }
        {
            let motion = gtk::EventControllerMotion::new();
            let rev = hover_rev.clone();
            motion.connect_enter(move |_, _, _| rev.set_reveal_child(true));
            let rev2 = hover_rev.clone();
            motion.connect_leave(move |_| rev2.set_reveal_child(false));
            pill.add_controller(motion);
        }

        Self { win, time_label }
    }

    pub fn refresh(&self, state: &SharedApp) {
        if !self.win.is_visible() {
            return;
        }
        let s = snapshot(state);
        self.time_label.set_text(&fmt_time(s.remaining));
    }

    pub fn window(&self) -> gtk::Window {
        self.win.clone()
    }

    pub fn present(&self) {
        self.win.present();
    }
}
