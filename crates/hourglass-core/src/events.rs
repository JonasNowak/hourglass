//! Event stream (§11.3). Emitted by the engine on every transition; hosts
//! forward to widgets, blocker, logging adapters. Wire format: JSON object
//! with a `type` discriminator matching the spec's event names.

use serde::Serialize;

use crate::phase::Phase;
use crate::stats::SessionRecordDto;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum EngineEvent {
    SessionStarted {
        phase: Phase,
        title: String,
        tag: String,
        will_complete_at: i64,
        cycle_progress: u32,
    },
    SessionPaused {
        phase: Phase,
        remaining_seconds: u32,
    },
    SessionResumed {
        phase: Phase,
        title: String,
        tag: String,
        will_complete_at: i64,
        cycle_progress: u32,
    },
    SessionCompleted {
        record: SessionRecordDto,
        cycle_progress: u32,
    },
    SessionSkipped {
        phase: Phase,
        #[serde(skip_serializing_if = "Option::is_none")]
        record: Option<SessionRecordDto>,
    },
    /// Not in the spec's event list; carries the incomplete session record
    /// produced by Previous/Next/Reset on a started session (§8.1) so hosts
    /// can persist it. Widgets ignore unknown event types.
    SessionRestarted {
        record: SessionRecordDto,
    },
    CycleReset,
    PhaseChanged {
        phase: Phase,
    },
    BlockerEnabled {
        enabled: bool,
    },
}

impl EngineEvent {
    /// Spec event name (§11.3).
    pub fn name(&self) -> &'static str {
        match self {
            Self::SessionStarted { .. } => "sessionStarted",
            Self::SessionPaused { .. } => "sessionPaused",
            Self::SessionResumed { .. } => "sessionResumed",
            Self::SessionCompleted { .. } => "sessionCompleted",
            Self::SessionSkipped { .. } => "sessionSkipped",
            Self::SessionRestarted { .. } => "sessionRestarted",
            Self::CycleReset => "cycleReset",
            Self::PhaseChanged { .. } => "phaseChanged",
            Self::BlockerEnabled { .. } => "blockerEnabled",
        }
    }
}
