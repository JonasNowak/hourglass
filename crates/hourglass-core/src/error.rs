//! Core errors. `CommitmentLocked` is the §4.3 rejection; adapters map it to
//! hidden/disabled UI, not an error dialog.

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoreError {
    #[error("rejected: Commitment Mode locks a running Hourglass (§4.3)")]
    CommitmentLocked,
    #[error("breaks cannot have a title or tag (§4.5)")]
    NotAllowedOnBreak,
    #[error("duration must be between 1 and 90 minutes, got {0}")]
    InvalidDuration(u32),
    #[error("cycle length must be between 1 and 10, got {0}")]
    InvalidCycleLength(u32),
    #[error("unknown phase id: {0}")]
    InvalidPhase(String),
}
