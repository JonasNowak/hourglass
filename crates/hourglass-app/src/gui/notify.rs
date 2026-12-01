//! Notifications (§6): completion notices with the daily quote when enabled,
//! and a direct "Start Hourglass" action on break completion (§12). Copy and
//! formatting follow the reference: `HOURGLASS` app name, an action-style
//! heading, and `"Quote" – Author` on the same line.

use crate::app::SharedApp;
use hourglass_core::phase::Phase;
use hourglass_core::settings::Settings;
use serde_json::Value;

/// Fire-and-forget completion notification. `wait_for_action` runs on a
/// worker thread so the UI never blocks, and errors are logged rather than panicking.
pub fn completed(state: SharedApp, settings: &Settings, title: &str, phase: Phase, quote: &Value) {
    let is_hourglass = phase == Phase::Hourglass;
    let summary = if is_hourglass {
        "Hourglass complete. Time for a break!".to_string()
    } else {
        "Break is over. Let's get back to work!".to_string()
    };
    let mut body = String::new();
    if settings.show_quotes {
        body = format!(
            "\"{}\" – {}",
            quote["text"].as_str().unwrap_or(""),
            quote["author"].as_str().unwrap_or("")
        );
    } else if is_hourglass && title != "Hourglass" && !title.is_empty() {
        body = format!("Completed “{title}”.");
    }

    std::thread::spawn(move || {
        let mut n = notify_rust::Notification::new();
        n.appname("HOURGLASS").icon("hourglass").summary(&summary).body(&body);
        if !is_hourglass {
            n.action("start", "Start Hourglass");
            match n.show() {
                Ok(handle) => {
                    handle.wait_for_action(|action| {
                        if action == "start" {
                            crate::gui::run_cmd(&state, false, |e, now| e.start(now));
                        }
                    });
                }
                Err(e) => eprintln!("hourglass: notification failed: {e}"),
            }
        } else if let Err(e) = n.show() {
            eprintln!("hourglass: notification failed: {e}");
        }
    });
}
