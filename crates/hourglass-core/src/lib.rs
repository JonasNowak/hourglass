//! Hourglass core (§2): headless, testable, zero adapters. No UI, no audio,
//! no IPC — hosts drive [`Engine`] and consume [`EngineEvent`]s. No network,
//! ever (§14.11).

pub mod blocker;
pub mod engine;
pub mod error;
pub mod events;
pub mod phase;
pub mod quotes;
pub mod settings;
pub mod stats;
pub mod tags;
pub mod time;

pub use engine::{Engine, StatusDto, TimerSnapshot};
pub use error::CoreError;
pub use events::EngineEvent;
pub use phase::{Phase, SessionState};
pub use settings::Settings;
