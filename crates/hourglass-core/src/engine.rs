//! Timer engine (§4). Single source of truth for the §3.3 status. Wall-clock
//! countdown (`will_complete_at`), tickless: hosts call [`Engine::poll`] at
//! 1 Hz or arm a timer to the deadline; every command returns the events it
//! produced (§11.3) so hosts can persist the snapshot (§10) and notify
//! adapters. All time is unix seconds.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::events::EngineEvent;
use crate::phase::{Phase, SessionState};
use crate::settings::Settings;
use crate::stats::{SessionRecord, SessionRecordDto};

/// Persisted timer snapshot (§10): written on every transition so a relaunched
/// process reconstructs exact remaining time from `will_complete_at` (§4.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerSnapshot {
    pub phase: Phase,
    pub state: SessionState,
    pub remaining_seconds: u32,
    pub title: String,
    pub tag: String,
    /// 0-based slot in the ordered cycle (§3.1).
    pub session_index: u32,
    pub cycle_length: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub will_complete_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub active_seconds: u32,
}

/// The exact `status` payload (§3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusDto {
    pub phase: String,
    pub state: String,
    pub remaining_seconds: u32,
    pub title: String,
    pub tag: String,
    pub cycle_progress: u32,
    pub cycle_length: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub will_complete_at: Option<String>,
}

/// Ordered cycle slot → phase (§3.1): `[hourglass, short] × N + [long]`.
fn slot_phase(slot: usize, cycle_length: u32) -> Phase {
    let total = 2 * cycle_length as usize + 1;
    if slot + 1 == total {
        Phase::LongBreak
    } else if slot.is_multiple_of(2) {
        Phase::Hourglass
    } else {
        Phase::ShortBreak
    }
}

/// The engine. `remaining` is authoritative when pending/paused; while
/// running, remaining time derives from `will_complete_at`.
#[derive(Debug, Clone)]
pub struct Engine {
    settings: Settings,
    /// 0-based slot in the cycle.
    idx: usize,
    state: SessionState,
    remaining: u32,
    title: String,
    tag: String,
    will_complete_at: Option<i64>,
    /// When the current session instance first started (for records).
    started_at: Option<i64>,
    /// Active (non-paused) seconds accumulated this session instance.
    active_seconds: u32,
    /// Budget of the current running stretch, for pause bookkeeping.
    stretch_start_remaining: u32,
    blocker_active: bool,
}

impl Engine {
    pub fn new(settings: Settings) -> Result<Self, CoreError> {
        settings.validate()?;
        let remaining = settings.minutes(Phase::Hourglass) * 60;
        Ok(Self {
            settings,
            idx: 0,
            state: SessionState::Pending,
            remaining,
            title: String::new(),
            tag: String::new(),
            will_complete_at: None,
            started_at: None,
            active_seconds: 0,
            stretch_start_remaining: 0,
            blocker_active: false,
        })
    }

    /// Reconstruct from a persisted snapshot (§4.2). A running session whose
    /// `will_complete_at` already passed is restored with `remaining == 0`;
    /// the next [`Engine::poll`] completes it.
    pub fn restore(settings: Settings, snap: TimerSnapshot, now: i64) -> Result<Self, CoreError> {
        settings.validate()?;
        let mut this = Self::new(settings)?;
        this.idx = (snap.session_index as usize).min(this.total() - 1);
        this.title = snap.title;
        this.tag = snap.tag;
        this.started_at = snap.started_at;
        this.active_seconds = snap.active_seconds;
        this.state = snap.state;
        match snap.state {
            SessionState::Running => match snap.will_complete_at {
                Some(wca) => {
                    this.will_complete_at = Some(wca);
                    this.remaining = (wca - now).max(0) as u32;
                    this.stretch_start_remaining = snap.remaining_seconds;
                }
                // Corrupt snapshot: degrade to paused with the frozen value.
                None => {
                    this.state = SessionState::Paused;
                    this.remaining = snap.remaining_seconds;
                }
            },
            _ => {
                this.remaining = snap.remaining_seconds;
            }
        }
        this.blocker_active = this.phase() == Phase::Hourglass && this.state == SessionState::Running;
        Ok(this)
    }

    // ---- Queries -------------------------------------------------------

    fn total(&self) -> usize {
        2 * self.settings.cycle_length as usize + 1
    }

    pub fn phase(&self) -> Phase {
        slot_phase(self.idx, self.settings.cycle_length)
    }

    pub fn state(&self) -> SessionState {
        self.state
    }

    /// Remaining seconds, recomputed from the wall clock while running.
    pub fn remaining(&self, now: i64) -> u32 {
        match (self.state, self.will_complete_at) {
            (SessionState::Running, Some(wca)) => (wca - now).max(0) as u32,
            _ => self.remaining,
        }
    }

    pub fn will_complete_at(&self) -> Option<i64> {
        self.will_complete_at
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// 1-based position over the *hourglass* count (§4.6).
    pub fn cycle_progress(&self) -> u32 {
        if self.idx + 1 == self.total() {
            self.settings.cycle_length
        } else {
            (self.idx / 2) as u32 + 1
        }
    }

    pub fn session_index(&self) -> u32 {
        self.idx as u32
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// True when Restart-cycle should be hidden (already at pending hourglass 1).
    pub fn at_cycle_start(&self) -> bool {
        self.idx == 0 && self.state == SessionState::Pending
    }

    pub fn snapshot(&self) -> TimerSnapshot {
        TimerSnapshot {
            phase: self.phase(),
            state: self.state,
            remaining_seconds: self.remaining,
            title: self.title.clone(),
            tag: self.tag.clone(),
            session_index: self.idx as u32,
            cycle_length: self.settings.cycle_length,
            will_complete_at: self.will_complete_at,
            started_at: self.started_at,
            active_seconds: self.active_seconds,
        }
    }

    /// The §3.3 status payload.
    pub fn status(&self, now: i64) -> StatusDto {
        StatusDto {
            phase: self.phase().id().to_string(),
            state: self.state.id().to_string(),
            remaining_seconds: self.remaining(now),
            title: self.title.clone(),
            tag: self.tag.clone(),
            cycle_progress: self.cycle_progress(),
            cycle_length: self.settings.cycle_length,
            will_complete_at: (self.state == SessionState::Running)
                .then_some(self.will_complete_at)
                .flatten()
                .map(crate::time::iso8601_utc),
        }
    }

    // ---- Commands (§4.1) -----------------------------------------------

    /// Commitment Mode (§4.3) rejection predicate. §4.3 is authoritative over
    /// the looser wording in §4.1: commands are rejected while an Hourglass is
    /// running; breaks stay fully controllable.
    pub fn commitment_locked(&self) -> bool {
        self.settings.commitment_mode
            && self.phase() == Phase::Hourglass
            && self.state == SessionState::Running
    }

    fn emit_blocker(&mut self, events: &mut Vec<EngineEvent>) {
        let active = self.phase() == Phase::Hourglass && self.state == SessionState::Running;
        if active != self.blocker_active {
            self.blocker_active = active;
            events.push(EngineEvent::BlockerEnabled { enabled: active });
        }
    }

    fn enter_running(&mut self, now: i64, events: &mut Vec<EngineEvent>) {
        self.stretch_start_remaining = self.remaining;
        self.will_complete_at = Some(now + self.remaining as i64);
        if self.started_at.is_none() {
            self.started_at = Some(now);
        }
        self.state = SessionState::Running;
        let ev = EngineEvent::SessionStarted {
            phase: self.phase(),
            title: self.title.clone(),
            tag: self.tag.clone(),
            will_complete_at: self.will_complete_at.expect("just set"),
            cycle_progress: self.cycle_progress(),
        };
        events.push(ev);
    }

    /// Start / resume (§4.1 Start). Paused sessions resume from the saved
    /// remaining time and emit `sessionResumed` instead of `sessionStarted`.
    pub fn start(&mut self, now: i64) -> Result<Vec<EngineEvent>, CoreError> {
        let mut events = Vec::new();
        let was_paused = self.state == SessionState::Paused;
        match self.state {
            SessionState::Pending | SessionState::Paused => {
                self.enter_running(now, &mut events);
                if was_paused {
                    if let Some(EngineEvent::SessionStarted { phase, title, tag, will_complete_at, cycle_progress }) =
                        events.pop()
                    {
                        events.push(EngineEvent::SessionResumed {
                            phase,
                            title,
                            tag,
                            will_complete_at,
                            cycle_progress,
                        });
                    }
                }
            }
            SessionState::Running => {}
        }
        self.emit_blocker(&mut events);
        Ok(events)
    }

    /// Stop / pause (§4.1). Keeps remaining time (§14.2).
    pub fn pause(&mut self, now: i64) -> Result<Vec<EngineEvent>, CoreError> {
        if self.commitment_locked() {
            return Err(CoreError::CommitmentLocked);
        }
        let mut events = Vec::new();
        if self.state == SessionState::Running {
            if let Some(wca) = self.will_complete_at {
                let rem = (wca - now).max(0) as u32;
                self.active_seconds += self.stretch_start_remaining.saturating_sub(rem);
                self.remaining = rem;
                events.push(EngineEvent::SessionPaused {
                    phase: self.phase(),
                    remaining_seconds: rem,
                });
            }
            self.will_complete_at = None;
            self.state = SessionState::Paused;
        }
        self.emit_blocker(&mut events);
        Ok(events)
    }

    /// Skip (§4.1): end the current session and advance; auto-start rules
    /// (§4.4) decide whether the next session starts immediately. During a
    /// break the UI labels this "Skip break".
    pub fn skip(&mut self, now: i64) -> Result<Vec<EngineEvent>, CoreError> {
        if self.commitment_locked() {
            return Err(CoreError::CommitmentLocked);
        }
        let mut events = Vec::new();
        let phase = self.phase();
        let record = self.abandon_current(now);
        self.clear_session_instance();
        events.push(EngineEvent::SessionSkipped { phase, record: record.as_ref().map(Into::into) });
        self.advance(now, &mut events);
        Ok(events)
    }

    /// Next (§4.1): forward navigation always leaves the session pending.
    pub fn next(&mut self, now: i64) -> Result<Vec<EngineEvent>, CoreError> {
        if self.commitment_locked() {
            return Err(CoreError::CommitmentLocked);
        }
        let mut events = Vec::new();
        if self.state != SessionState::Pending {
            let record = self.abandon_current(now);
            self.clear_session_instance();
            self.record_restart(&mut events, record);
        }
        let old = self.phase();
        self.idx = (self.idx + 1) % self.total();
        self.state = SessionState::Pending;
        self.remaining = self.settings.minutes(self.phase()) * 60;
        self.push_phase_changed(&mut events, old);
        self.emit_blocker(&mut events);
        Ok(events)
    }

    /// Previous (§4.1): pending → preceding slot (clamps at cycle start);
    /// started → restart current session as pending, full duration.
    pub fn previous(&mut self, now: i64) -> Result<Vec<EngineEvent>, CoreError> {
        if self.commitment_locked() {
            return Err(CoreError::CommitmentLocked);
        }
        let mut events = Vec::new();
        if self.state != SessionState::Pending {
            let record = self.abandon_current(now);
            self.clear_session_instance();
            self.state = SessionState::Pending;
            self.remaining = self.settings.minutes(self.phase()) * 60;
            self.record_restart(&mut events, record);
        } else {
            let old = self.phase();
            self.idx = self.idx.saturating_sub(1);
            self.remaining = self.settings.minutes(self.phase()) * 60;
            self.push_phase_changed(&mut events, old);
        }
        self.emit_blocker(&mut events);
        Ok(events)
    }

    /// Restart cycle / Reset (§4.1): pending Hourglass 1, never auto-starts; clears
    /// title/tag ("until … the cycle restarts", §4.5).
    pub fn reset(&mut self, now: i64) -> Result<Vec<EngineEvent>, CoreError> {
        if self.commitment_locked() {
            return Err(CoreError::CommitmentLocked);
        }
        let mut events = Vec::new();
        let record = self.abandon_current(now);
        self.clear_session_instance();
        self.idx = 0;
        self.state = SessionState::Pending;
        self.remaining = self.settings.minutes(Phase::Hourglass) * 60;
        self.title.clear();
        self.tag.clear();
        self.record_restart(&mut events, record);
        events.push(EngineEvent::CycleReset);
        self.emit_blocker(&mut events);
        Ok(events)
    }

    /// Title on the current Hourglass only (§4.5). Empty restores the default name.
    pub fn set_title(&mut self, title: &str) -> Result<Vec<EngineEvent>, CoreError> {
        if self.phase().is_break() {
            return Err(CoreError::NotAllowedOnBreak);
        }
        self.title = title.to_string();
        Ok(Vec::new())
    }

    /// Tag on the current Hourglass only; breaks are untagged (§13.1).
    pub fn set_tag(&mut self, tag: &str) -> Result<Vec<EngineEvent>, CoreError> {
        if self.phase().is_break() {
            return Err(CoreError::NotAllowedOnBreak);
        }
        self.tag = tag.to_string();
        Ok(Vec::new())
    }

    /// In-session duration change (§4.7): pending → replaces remaining;
    /// running/paused → new duration replaces remaining time (from now).
    pub fn set_duration(
        &mut self,
        minutes: u32,
        phase: Option<Phase>,
        now: i64,
    ) -> Result<Vec<EngineEvent>, CoreError> {
        let phase = phase.unwrap_or_else(|| self.phase());
        self.settings.set_minutes(phase, minutes)?;
        if phase == self.phase() {
            let secs = minutes * 60;
            self.remaining = secs;
            if self.state == SessionState::Running {
                self.stretch_start_remaining = secs;
                self.will_complete_at = Some(now + secs as i64);
            }
        }
        Ok(Vec::new())
    }

    /// Replace settings wholesale (settings UI). A pending session follows its
    /// phase's new duration; running/paused sessions are untouched.
    pub fn set_settings(&mut self, settings: Settings) -> Result<Vec<EngineEvent>, CoreError> {
        settings.validate()?;
        self.settings = settings;
        self.idx = self.idx.min(self.total() - 1);
        if self.state == SessionState::Pending {
            self.remaining = self.settings.minutes(self.phase()) * 60;
        }
        Ok(Vec::new())
    }

    // ---- Completion ------------------------------------------------------

    /// Drive completions (§4.2): complete any session whose deadline passed,
    /// advancing per §4.4 (auto-start chains resolve in one call). Safe to
    /// call at any cadence.
    pub fn poll(&mut self, now: i64) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        // Bounded against pathological clock jumps; each iteration advances a
        // slot and every auto-started session lasts ≥ 60 s.
        for _ in 0..1000 {
            if self.state != SessionState::Running {
                break;
            }
            let Some(wca) = self.will_complete_at else { break };
            if now < wca {
                break;
            }
            let phase = self.phase();
            let duration = self.settings.minutes(phase) * 60;
            let started = self.started_at.unwrap_or(wca - duration as i64);
            let record = SessionRecord {
                id: Uuid::new_v4(),
                phase,
                title: if phase == Phase::Hourglass { self.title.clone() } else { String::new() },
                tag: if phase == Phase::Hourglass { self.tag.clone() } else { String::new() },
                started_at: started,
                ended_at: wca,
                duration_seconds: duration,
                completed: true,
            };
            let cycle_progress = self.cycle_progress();
            self.clear_session_instance();
            events.push(EngineEvent::SessionCompleted {
                record: SessionRecordDto::from(&record),
                cycle_progress,
            });
            self.advance(now, &mut events);
        }
        events
    }

    // ---- Internals ---------------------------------------------------------

    /// End the current session instance without advancing. Returns the
    /// incomplete record (§8.1) if the session had started.
    fn abandon_current(&mut self, now: i64) -> Option<SessionRecord> {
        if self.state == SessionState::Running {
            if let Some(wca) = self.will_complete_at {
                let rem = (wca - now).max(0) as u32;
                self.active_seconds += self.stretch_start_remaining.saturating_sub(rem);
            }
        }
        let started = self.started_at?;
        let phase = self.phase();
        Some(SessionRecord {
            id: Uuid::new_v4(),
            phase,
            title: if phase == Phase::Hourglass { self.title.clone() } else { String::new() },
            tag: if phase == Phase::Hourglass { self.tag.clone() } else { String::new() },
            started_at: started,
            ended_at: now,
            duration_seconds: self.active_seconds,
            completed: false,
        })
    }

    fn clear_session_instance(&mut self) {
        self.started_at = None;
        self.active_seconds = 0;
        self.stretch_start_remaining = 0;
        self.will_complete_at = None;
    }

    /// Move to the next slot (wrapping after the Long Break, §4.4) and apply
    /// auto-start rules. Clears title/tag: they belonged to the ended session.
    fn advance(&mut self, now: i64, events: &mut Vec<EngineEvent>) {
        let ended_hourglass = self.phase() == Phase::Hourglass;
        self.idx = (self.idx + 1) % self.total();
        self.clear_session_instance();
        self.title.clear();
        self.tag.clear();
        self.state = SessionState::Pending;
        self.remaining = self.settings.minutes(self.phase()) * 60;
        events.push(EngineEvent::PhaseChanged { phase: self.phase() });
        let auto_start = if ended_hourglass {
            self.settings.auto_start_breaks
        } else {
            self.settings.auto_start_hourglasses
        };
        if auto_start {
            self.enter_running(now, events);
        }
        self.emit_blocker(events);
    }

    fn record_restart(&mut self, events: &mut Vec<EngineEvent>, record: Option<SessionRecord>) {
        if let Some(r) = record {
            events.push(EngineEvent::SessionRestarted { record: SessionRecordDto::from(&r) });
        }
    }

    fn push_phase_changed(&mut self, events: &mut Vec<EngineEvent>, old: Phase) {
        if self.phase() != old {
            events.push(EngineEvent::PhaseChanged { phase: self.phase() });
        }
    }
}
