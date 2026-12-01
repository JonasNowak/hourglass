//! Settings (§5), persisted as one JSON blob (§10). The core enforces 1–90 min
//! durations and cycle 1–10 (§5.1 note: free-tier value lists are a UI concern);
//! all features are unlocked (§13 defaults).

use serde::{Deserialize, Serialize};

use crate::blocker::BlockerConfig;
use crate::error::CoreError;
use crate::phase::Phase;

pub const MIN_MINUTES: u32 = 1;
pub const MAX_MINUTES: u32 = 90;
pub const MIN_CYCLE: u32 = 1;
pub const MAX_CYCLE: u32 = 10;

/// §5.3 Appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

/// §5.6 tray/menu-bar icon style. `Solid`, `Circular`, `ProgressBar` were
/// gated in the original (§13); unlocked here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IconStyle {
    Default,
    Classic,
    Solid,
    Circular,
    ProgressBar,
}

/// §5.5 launcher / desktop-shell behavior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LauncherSettings {
    pub launch_at_login: bool,
    pub show_window_at_launch: bool,
    pub reset_cycle_at_launch: bool,
    pub start_timer_at_launch: bool,
    pub fullscreen_break: bool,
    pub hide_window_on_start: bool,
    pub statistics_separate_window: bool,
    pub keep_window_on_top: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            show_window_at_launch: true,
            reset_cycle_at_launch: false,
            start_timer_at_launch: false,
            fullscreen_break: false,
            hide_window_on_start: false,
            statistics_separate_window: false,
            keep_window_on_top: false,
        }
    }
}

/// §5.6 tray icon settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TraySettings {
    pub icon_style: IconStyle,
    pub colored_break_icon: bool,
    pub show_title_in_tray: bool,
}

impl Default for TraySettings {
    fn default() -> Self {
        Self { icon_style: IconStyle::Default, colored_break_icon: true, show_title_in_tray: false }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    // §5.1 Sessions
    pub hourglass_minutes: u32,
    pub short_break_minutes: u32,
    pub long_break_minutes: u32,
    pub cycle_length: u32,
    pub auto_start_breaks: bool,
    pub auto_start_hourglasses: bool,

    // §5.2 Notifications & sound
    pub notifications_enabled: bool,
    pub hourglass_complete_sound: String,
    pub break_complete_sound: String,
    pub sound_volume: u8,
    pub show_quotes: bool,
    pub metronome: bool,
    pub metronome_volume: u8,

    // §5.3 Appearance
    pub appearance: Appearance,

    // §5.4 Commitment Mode
    pub commitment_mode: bool,

    // §7 Blocking
    pub blocker: BlockerConfig,

    // §5.5 / §5.6 (app-level, persisted with the rest of §5)
    pub launcher: LauncherSettings,
    pub tray: TraySettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hourglass_minutes: 25,
            short_break_minutes: 5,
            long_break_minutes: 30,
            cycle_length: 4,
            auto_start_breaks: false,
            auto_start_hourglasses: false,
            notifications_enabled: true,
            hourglass_complete_sound: "chime".into(),
            break_complete_sound: "chime".into(),
            sound_volume: 100,
            show_quotes: false,
            metronome: false,
            metronome_volume: 50,
            appearance: Appearance::default(),
            commitment_mode: false,
            blocker: BlockerConfig::default(),
            launcher: LauncherSettings::default(),
            tray: TraySettings::default(),
        }
    }
}

impl Settings {
    /// Core-level value validation (§5.1).
    pub fn validate(&self) -> Result<(), CoreError> {
        for (m, phase) in [
            (self.hourglass_minutes, Phase::Hourglass),
            (self.short_break_minutes, Phase::ShortBreak),
            (self.long_break_minutes, Phase::LongBreak),
        ] {
            if !(MIN_MINUTES..=MAX_MINUTES).contains(&m) {
                return Err(CoreError::InvalidDuration(m));
            }
            let _ = phase;
        }
        if !(MIN_CYCLE..=MAX_CYCLE).contains(&self.cycle_length) {
            return Err(CoreError::InvalidCycleLength(self.cycle_length));
        }
        Ok(())
    }

    pub fn minutes(&self, phase: Phase) -> u32 {
        match phase {
            Phase::Hourglass => self.hourglass_minutes,
            Phase::ShortBreak => self.short_break_minutes,
            Phase::LongBreak => self.long_break_minutes,
        }
    }

    /// In-session duration change (§4.7). Caller applies engine-side effects.
    pub fn set_minutes(&mut self, phase: Phase, minutes: u32) -> Result<(), CoreError> {
        if !(MIN_MINUTES..=MAX_MINUTES).contains(&minutes) {
            return Err(CoreError::InvalidDuration(minutes));
        }
        match phase {
            Phase::Hourglass => self.hourglass_minutes = minutes,
            Phase::ShortBreak => self.short_break_minutes = minutes,
            Phase::LongBreak => self.long_break_minutes = minutes,
        }
        Ok(())
    }
}
