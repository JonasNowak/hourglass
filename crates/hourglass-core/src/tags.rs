//! Tags and presets (§13.1). A session has one tag or none; the engine tracks
//! tag *titles* on sessions, this module owns tag identity and presets.
//! All gated features are unlocked (§13).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::settings::Settings;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    pub id: Uuid,
    pub title: String,
    pub color: String,
    /// Display order (§11.2 `tags` query order).
    pub order: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
}

/// A tag's own session settings (§13.1 "Use Preset").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub hourglass_minutes: u32,
    pub short_break_minutes: u32,
    pub long_break_minutes: u32,
    pub cycle_length: u32,
    pub auto_start_breaks: bool,
    pub auto_start_hourglasses: bool,
}

/// Shipped defaults: Work, Personal, Study (§13.1).
pub fn defaults() -> Vec<Tag> {
    [("Work", "#3584e4"), ("Personal", "#33d17a"), ("Study", "#e01b24")]
        .into_iter()
        .enumerate()
        .map(|(i, (title, color))| Tag {
            id: Uuid::new_v4(),
            title: title.into(),
            color: color.into(),
            order: i as i64,
            preset: None,
        })
        .collect()
}

impl Tag {
    /// Selecting a tag with a preset applies it immediately (§13.1). The
    /// caller keeps the returned backup to restore on deselect.
    pub fn apply_preset(&self, settings: &mut Settings) -> Settings {
        let backup = settings.clone();
        if let Some(p) = &self.preset {
            settings.hourglass_minutes = p.hourglass_minutes;
            settings.short_break_minutes = p.short_break_minutes;
            settings.long_break_minutes = p.long_break_minutes;
            settings.cycle_length = p.cycle_length;
            settings.auto_start_breaks = p.auto_start_breaks;
            settings.auto_start_hourglasses = p.auto_start_hourglasses;
        }
        backup
    }
}
