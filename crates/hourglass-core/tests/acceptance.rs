//! §14 acceptance checklist — the headless subset (items 1–7, 9, 10; item 12
//! is the suite itself). Fixed epoch T0 keeps assertions deterministic.

use hourglass_core::blocker::{site_blocked, site_matches, BlockerConfig, BlockerMode};
use hourglass_core::events::EngineEvent;
use hourglass_core::phase::{Phase, SessionState};
use hourglass_core::quotes::quote_of_day;
use hourglass_core::settings::Settings;
use hourglass_core::stats::{
    aggregate, export_csv, export_ics, export_text, period_summary, streak, Metric, Period,
    PeriodSummary, SessionRecord, Streak,
};
use hourglass_core::tags::{Preset, Tag};
use hourglass_core::{CoreError, Engine, StatusDto};
use serde_json::json;
use uuid::Uuid;

const T0: i64 = 1_800_000_000;
const HOURGLASS_SECS: i64 = 25 * 60;
const SHORT: i64 = 5 * 60;
const LONG: i64 = 30 * 60;

fn engine() -> Engine {
    Engine::new(Settings::default()).unwrap()
}

fn has_blocker(events: &[EngineEvent], on: bool) -> bool {
    events.iter().any(|e| matches!(e, EngineEvent::BlockerEnabled { enabled } if *enabled == on))
}

/// §14.1 — default cycle 25/5/30, 4 Hourglasses, no auto-start; after 4 Hourglasses →
/// Long Break → wrap to pending Hourglass 1.
#[test]
fn default_cycle_runs_and_wraps() {
    let mut e = engine();
    assert_eq!(e.status(T0), StatusDto {
        phase: "hourglass".into(),
        state: "pending".into(),
        remaining_seconds: 1500,
        title: String::new(),
        tag: String::new(),
        cycle_progress: 1,
        cycle_length: 4,
        will_complete_at: None,
    });

    let mut t = T0;
    for session_k in 1..=4 {
        e.start(t).unwrap();
        let events = e.poll(t + HOURGLASS_SECS);
        assert_eq!(events.len(), 3, "completion emits completed+phaseChanged+blockerOff");
        assert!(matches!(&events[0], EngineEvent::SessionCompleted { record, cycle_progress }
            if record.completed && record.phase == Phase::Hourglass
                && record.duration_seconds == 1500 && *cycle_progress == session_k));

        // Each Hourglass is followed by a Short Break (§3.1), session 4 included.
        assert_eq!(e.phase(), Phase::ShortBreak);
        assert_eq!(e.state(), SessionState::Pending);
        assert_eq!(e.remaining(t + HOURGLASS_SECS), 300);
        assert_eq!(e.cycle_progress(), session_k, "short break after session {session_k} keeps k");
        t += HOURGLASS_SECS;
        e.start(t).unwrap();
        t += SHORT;
        e.poll(t);
    }
    // The cycle ends with one Long Break (k = N), then wraps to Hourglass 1.
    assert_eq!(e.phase(), Phase::LongBreak);
    assert_eq!(e.state(), SessionState::Pending);
    assert_eq!(e.remaining(t), 1800);
    assert_eq!(e.cycle_progress(), 4, "long break shows k = N");
    e.start(t).unwrap();
    t += LONG;
    e.poll(t);

    // Wrapped: pending Hourglass 1, fresh title/tag.
    let st = e.status(t);
    assert_eq!((st.phase.as_str(), st.state.as_str(), st.cycle_progress), ("hourglass", "pending", 1));
    assert_eq!(st.remaining_seconds, 1500);
}

/// §14.2 — pause keeps remaining; resume continues; restart mid-Hourglass
/// reconstructs remaining time from `willCompleteAt`.
#[test]
fn pause_resume_and_restore_reconstruct_remaining() {
    let mut e = engine();
    e.start(T0).unwrap();
    let events = e.pause(T0 + 600).unwrap();
    assert_eq!(events, vec![
        EngineEvent::SessionPaused { phase: Phase::Hourglass, remaining_seconds: 900 },
        EngineEvent::BlockerEnabled { enabled: false },
    ]);
    assert_eq!(e.remaining(T0 + 600), 900);
    assert!(e.status(T0 + 600).will_complete_at.is_none(), "paused drops willCompleteAt");

    let events = e.start(T0 + 1000).unwrap();
    assert!(matches!(events[0], EngineEvent::SessionResumed { phase: Phase::Hourglass, will_complete_at, .. }
        if will_complete_at == T0 + 1900));

    // Persist at T0+1200, relaunch "process" later: remaining derives from wca.
    let snap = e.snapshot();
    let restored = Engine::restore(Settings::default(), snap, T0 + 1200).unwrap();
    assert_eq!(restored.remaining(T0 + 1500), 400);
    assert_eq!(restored.status(T0 + 1500).will_complete_at.as_deref(), Some("2027-01-15T08:31:40Z"));

    // A deadline that passed while down completes on the first poll.
    let snap = e.snapshot();
    let mut restored = Engine::restore(Settings::default(), snap, T0 + 1900 + 5).unwrap();
    let events = restored.poll(T0 + 1900 + 5);
    assert!(matches!(&events[0], EngineEvent::SessionCompleted { record, .. }
        if record.completed && record.started_at == "2027-01-15T08:00:00Z"
            && record.ended_at == hourglass_core::time::iso8601_utc(T0 + 1900)));
}

/// §14.3 — skip from a Short Break starts the next Hourglass only when
/// "Start Hourglasses Automatically" is on; otherwise pending.
#[test]
fn skip_from_break_respects_auto_start_hourglasses() {
    let mut settings = Settings::default();
    settings.auto_start_hourglasses = true;
    let mut e = Engine::new(settings).unwrap();
    e.start(T0).unwrap();
    e.poll(T0 + HOURGLASS_SECS); // → pending short break
    assert_eq!(e.phase(), Phase::ShortBreak);
    let events = e.skip(T0 + HOURGLASS_SECS + 10).unwrap();
    assert!(matches!(events[0], EngineEvent::SessionSkipped { phase: Phase::ShortBreak, record: None }));
    assert_eq!(e.state(), SessionState::Running, "auto-start Hourglasses → next hourglass runs immediately");
    assert_eq!(e.phase(), Phase::Hourglass);
    assert_eq!(e.cycle_progress(), 2);

    let mut e = engine(); // auto-start off
    e.start(T0).unwrap();
    e.poll(T0 + HOURGLASS_SECS);
    e.skip(T0 + HOURGLASS_SECS + 10).unwrap();
    assert_eq!(e.state(), SessionState::Pending);
    assert_eq!(e.phase(), Phase::Hourglass);
}

/// §14.4 — Restart cycle → pending Hourglass 1, not running.
#[test]
fn reset_returns_to_pending_hourglass1() {
    let mut e = engine();
    e.start(T0).unwrap();
    e.set_title("Write spec").unwrap();
    e.pause(T0 + 60).unwrap();
    let events = e.reset(T0 + 120).unwrap();
    assert!(events.iter().any(|ev| matches!(ev, EngineEvent::CycleReset)));
    assert!(events.iter().any(|ev| matches!(ev, EngineEvent::SessionRestarted { record }
        if !record.completed && record.duration_seconds == 60 && record.title == "Write spec")));
    let st = e.status(T0 + 120);
    assert_eq!((st.phase.as_str(), st.state.as_str(), st.cycle_progress), ("hourglass", "pending", 1));
    assert!(st.title.is_empty(), "cycle restart clears the title (§4.5)");
    assert!(e.at_cycle_start());
}

/// §14.5 — Previous clamps at cycle start; Previous mid-running restarts the
/// current session; Commitment Mode locks a running Hourglass against
/// stop/skip/reset and disables Previous/Next.
#[test]
fn previous_clamps_restarts_and_commitment_locks() {
    // Clamp at cycle start.
    let mut e = engine();
    e.previous(T0).unwrap();
    assert_eq!((e.phase(), e.state(), e.cycle_progress()), (Phase::Hourglass, SessionState::Pending, 1));

    // Mid-running restart: full duration, pending, title kept (§4.5).
    e.start(T0).unwrap();
    e.set_title("Deep work").unwrap();
    e.previous(T0 + 700).unwrap();
    assert_eq!(e.state(), SessionState::Pending);
    assert_eq!(e.remaining(T0 + 700), 1500);
    assert_eq!(e.title(), "Deep work");

    // Commitment Mode: running Hourglass rejects pause/skip/reset/previous/next.
    let mut settings = Settings::default();
    settings.commitment_mode = true;
    let mut e = Engine::new(settings).unwrap();
    e.start(T0).unwrap();
    for res in [
        e.pause(T0 + 1),
        e.skip(T0 + 1),
        e.reset(T0 + 1),
        e.previous(T0 + 1),
        e.next(T0 + 1),
    ] {
        assert_eq!(res.unwrap_err(), CoreError::CommitmentLocked);
    }
    assert_eq!(e.state(), SessionState::Running, "hourglass keeps running under commitment");

    // Breaks stay fully controllable under Commitment Mode.
    let events = e.poll(T0 + HOURGLASS_SECS);
    assert_eq!(e.phase(), Phase::ShortBreak);
    assert!(!events.is_empty());
    e.skip(T0 + HOURGLASS_SECS + 1).unwrap(); // break skip allowed
}

/// §14.6 — `status` JSON matches §3.3 exactly; `willCompleteAt` only when
/// running.
#[test]
fn status_json_shape() {
    let mut e = engine();
    let v = serde_json::to_value(e.status(T0)).unwrap();
    assert_eq!(
        v,
        json!({
            "phase": "hourglass",
            "state": "pending",
            "remainingSeconds": 1500,
            "title": "",
            "tag": "",
            "cycleProgress": 1,
            "cycleLength": 4
        })
    );

    e.set_title("Write spec").unwrap();
    e.set_tag("Work").unwrap();
    e.start(T0).unwrap();
    let v = serde_json::to_value(e.status(T0)).unwrap();
    assert_eq!(v["title"], "Write spec");
    assert_eq!(v["tag"], "Work");
    assert_eq!(v["willCompleteAt"], "2027-01-15T08:25:00Z");
    let s = serde_json::to_string(&e.status(T0)).unwrap();
    let order = ["\"phase\"", "\"state\"", "\"remainingSeconds\"", "\"title\"", "\"tag\"", "\"cycleProgress\"", "\"cycleLength\"", "\"willCompleteAt\""];
    let mut pos = 0usize;
    for key in order {
        let at = s[pos..].find(key).expect("key present and ordered") + pos;
        assert!(at >= pos);
        pos = at + key.len();
    }
}

/// §14.7 — blocker active iff an Hourglass is running; matching semantics.
#[test]
fn blocker_matching_and_activation() {
    // Matching rules (§7 verbatim).
    assert!(site_matches("https://www.facebook.com/feed", "facebook"));
    assert!(site_matches("https://business.facebook.com", "facebook"));
    assert!(site_matches("https://www.facebook.com", "*https://www.facebook.com"));
    assert!(!site_matches("https://business.facebook.com", "*https://www.facebook.com"));

    let mut cfg = BlockerConfig {
        enabled: true,
        mode: BlockerMode::Block,
        apps: vec![],
        sites: vec!["facebook".into()],
    };
    assert!(site_blocked("https://x.facebook.com", &cfg));
    assert!(!site_blocked("https://example.com", &cfg));
    cfg.mode = BlockerMode::Allow;
    cfg.sites = vec!["docs.rs".into()];
    assert!(!site_blocked("https://docs.rs/std", &cfg));
    assert!(site_blocked("https://youtube.com", &cfg));

    // Activation: tied to Hourglass running.
    let mut e = engine();
    let events = e.start(T0).unwrap();
    assert!(has_blocker(&events, true), "hourglass start enables blocker");
    let events = e.start(T0 + 1).unwrap(); // already running: no-op
    assert!(!has_blocker(&events, true) && !has_blocker(&events, false), "no duplicate events while on");
    let events = e.pause(T0 + 2).unwrap();
    assert!(has_blocker(&events, false), "pause disables blocker");
    let events = e.start(T0 + 3).unwrap(); // resume
    assert!(has_blocker(&events, true), "resume re-enables blocker");
    let events = e.poll(T0 + HOURGLASS_SECS + 1); // deadline moved when we resumed
    assert!(has_blocker(&events, false), "completion (→ break) disables blocker");

    // A running break never enables it.
    let mut e = engine();
    e.start(T0).unwrap();
    e.poll(T0 + HOURGLASS_SECS);
    let events = e.start(T0 + HOURGLASS_SECS).unwrap();
    assert!(!has_blocker(&events, true));
}

/// §14.8 — presets apply durations+cycle+auto-start on select and restore on
/// deselect (core-level semantics; delete→untagged is a store test).
#[test]
fn tag_presets_apply_and_restore() {
    let mut settings = Settings::default();
    let tag = Tag {
        id: Uuid::new_v4(),
        title: "Deep work".into(),
        color: "#a51d2d".into(),
        order: 0,
        preset: Some(Preset {
            hourglass_minutes: 50,
            short_break_minutes: 10,
            long_break_minutes: 20,
            cycle_length: 2,
            auto_start_breaks: true,
            auto_start_hourglasses: false,
        }),
    };
    let backup = tag.apply_preset(&mut settings);
    assert_eq!((settings.hourglass_minutes, settings.cycle_length, settings.auto_start_breaks), (50, 2, true));
    assert_eq!((backup.hourglass_minutes, backup.cycle_length), (25, 4), "backup holds pre-preset settings");

    // Deselect restores (§13.1).
    settings = backup;
    assert_eq!((settings.hourglass_minutes, settings.cycle_length, settings.auto_start_breaks), (25, 4, false));

    // A tag without a preset changes nothing.
    let plain = Tag { id: Uuid::new_v4(), title: "Chores".into(), color: "#000".into(), order: 1, preset: None };
    let mut s2 = Settings::default();
    let backup2 = plain.apply_preset(&mut s2);
    assert_eq!(s2, backup2);
}

/// §14.9 — charts (count/time × day/week/month/year), CSV + text + ICS export.
#[test]
fn stats_aggregates_and_exports() {
    let tz = 3600; // UTC+1 to verify local date & time offset handling
    let day = |n: i64| n * 86_400;
    let mk = |day_off: i64, mins: u32, title: &str, tag: &str| SessionRecord {
        id: Uuid::new_v4(),
        phase: Phase::Hourglass,
        title: title.into(),
        tag: tag.into(),
        started_at: day(day_off) + 3600,
        ended_at: day(day_off) + 3600 + mins as i64 * 60,
        duration_seconds: mins * 60,
        completed: true,
    };
    let records = vec![
        mk(0, 25, "Spec", "Work"),
        mk(0, 25, "Spec", "Work"),
        mk(1, 50, "Deep work", "Work"),
        SessionRecord {
            id: Uuid::new_v4(),
            phase: Phase::Hourglass,
            title: "Abandoned".into(),
            tag: String::new(),
            started_at: day(1) + 100,
            ended_at: day(1) + 700,
            duration_seconds: 600,
            completed: false, // never charted
        },
    ];

    let days = aggregate(&records, Metric::Count, Period::Day, tz);
    assert_eq!(days, vec![
        hourglass_core::stats::Bucket { start_unix: -3600, value: 2 },
        hourglass_core::stats::Bucket { start_unix: 86_400 - 3600, value: 1 },
    ]);
    let weeks = aggregate(&records, Metric::Time, Period::Week, tz);
    assert_eq!(weeks.len(), 1);
    assert_eq!(weeks[0].value, 100, "time metric sums minutes (25+25+50)");
    let months = aggregate(&records, Metric::Count, Period::Month, tz);
    assert_eq!(months.len(), 1);

    let csv = export_csv(&records);
    assert!(csv.starts_with("id,phase,title,tag,startedAt,endedAt,durationSeconds,completed\n"));
    assert!(csv.contains("hourglass,Spec,Work,"), "title and tag columns present");
    assert!(!csv.contains("Abandoned"), "CSV exports completed sessions only (§8.6)");
    let text = export_text(&records, tz);
    assert!(text.contains("1970-01-01  02:00–02:25    25m  \"Spec\" [Work]"));
    assert!(text.contains("Total focus: 1h 40m across 3 hourglasses"));
    let ics = export_ics(&records);
    assert!(ics.contains("SUMMARY:Spec\r\nCATEGORIES:Work\r\n"));
}

/// §14.10 — streaks: focus-days increment; gaps ≤ 3 days survive; longer gaps
/// reset; longest streak computed over history.
#[test]
fn streak_rules() {
    let tz = 0;
    let day = |n: i64| n * 86_400;
    let rec = |d: i64| SessionRecord {
        id: Uuid::new_v4(),
        phase: Phase::Hourglass,
        title: String::new(),
        tag: String::new(),
        started_at: day(d) + 60,
        ended_at: day(d) + 1560,
        duration_seconds: 1500,
        completed: true,
    };

    // Consecutive days.
    let s = streak(&[rec(0), rec(1), rec(2)], tz, day(2) + 60);
    assert_eq!(s, Streak { current: 3, longest: 3 });

    // Rest days keep it alive: gap of exactly 3 survives (§8.5 pinned rule).
    let s = streak(&[rec(0), rec(3)], tz, day(3) + 60);
    assert_eq!(s.current, 2);
    // A gap of 4 between focus-days resets; observed from 4 days after the last.
    let s = streak(&[rec(0), rec(4)], tz, day(8) + 60);
    assert_eq!(s.current, 0);
    assert_eq!(s.longest, 1, "the 4-day gap broke both runs");

    // Longest is over all history even after a reset.
    let s = streak(&[rec(0), rec(1), rec(2), rec(10), rec(11)], tz, day(11) + 60);
    assert_eq!(s, Streak { current: 2, longest: 3 });

    // Today itself counts; yesterday alone counts.
    let s = streak(&[rec(5)], tz, day(5) + 60);
    assert_eq!(s, Streak { current: 1, longest: 1 });
    let s = streak(&[rec(4)], tz, day(5) + 60);
    assert_eq!(s.current, 1, "one-day gap from yesterday keeps the streak");
}

/// §4.2/§4.5/§8.1 — titles only on hourglasses; skipped hourglasses recorded incomplete;
/// incomplete duration = active seconds.
#[test]
fn titles_and_incomplete_records() {
    let mut e = engine();
    e.set_title("Write spec").unwrap(); // current phase is an Hourglass: allowed (§4.5)
    e.set_tag("Work").unwrap();
    e.start(T0).unwrap();
    e.pause(T0 + 300).unwrap();
    e.start(T0 + 400).unwrap();
    let events = e.skip(T0 + 1000).unwrap(); // 300s + 600s active
    assert!(matches!(&events[0], EngineEvent::SessionSkipped { phase: Phase::Hourglass, record: Some(r) }
        if !r.completed && r.title == "Write spec" && r.tag == "Work" && r.duration_seconds == 900));

    // Break rejects title/tag.
    let mut e = engine();
    e.start(T0).unwrap();
    e.poll(T0 + HOURGLASS_SECS);
    assert_eq!(e.set_title("nope"), Err(CoreError::NotAllowedOnBreak));
    assert_eq!(e.set_tag("Work"), Err(CoreError::NotAllowedOnBreak));
}

/// §4.7 — in-session duration change replaces remaining time.
#[test]
fn in_session_duration_change() {
    let mut e = engine();
    e.start(T0).unwrap();
    e.set_duration(45, None, T0 + 60).unwrap();
    assert_eq!(e.remaining(T0 + 60), 45 * 60);
    assert_eq!(e.will_complete_at(), Some(T0 + 60 + 45 * 60));
    assert_eq!(e.settings().hourglass_minutes, 45);

    // Changing a different phase leaves the current session alone.
    e.set_duration(10, Some(Phase::ShortBreak), T0 + 61).unwrap();
    assert_eq!(e.remaining(T0 + 61), 45 * 60 - 1);
    assert_eq!(e.settings().short_break_minutes, 10);

    // Out of range rejected.
    assert_eq!(e.set_duration(0, None, T0), Err(CoreError::InvalidDuration(0)));
    assert_eq!(e.set_duration(91, None, T0), Err(CoreError::InvalidDuration(91)));
}

/// §4.4 — auto-start Breaks after a completed Hourglass.
#[test]
fn auto_start_breaks_after_hourglass() {
    let mut settings = Settings::default();
    settings.auto_start_breaks = true;
    let mut e = Engine::new(settings).unwrap();
    e.start(T0).unwrap();
    let events = e.poll(T0 + HOURGLASS_SECS);
    assert!(events.iter().any(|ev| matches!(ev, EngineEvent::SessionStarted { phase: Phase::ShortBreak, .. })),
        "break auto-starts after a completed Hourglass");
    assert_eq!(e.state(), SessionState::Running);
    assert_eq!(e.remaining(T0 + HOURGLASS_SECS), 300);
}

/// §6/§12 — the quote corpus is deterministic per day.
#[test]
fn quotes_deterministic_per_day() {
    assert_eq!(quote_of_day(0).text, quote_of_day(hourglass_core::quotes::corpus_len() as i64).text);
    assert_ne!(quote_of_day(0).text, quote_of_day(1).text);
}

/// §8.2 — period navigation: local Day/Week/Month/Year windows, pinned
/// labels, zero-filled buckets, and the Hourglasses/Breaks breakdown.
#[test]
fn period_summary_windows_and_breakdown() {
    use hourglass_core::time::{day_start, days_from_civil};
    let tz = 0;
    let at = |y: i64, m: u32, d: u32, h: i64| day_start(days_from_civil(y, m, d), tz) + h * 3600;
    let mk = |phase: Phase, started_at: i64, mins: u32, completed: bool| SessionRecord {
        id: Uuid::new_v4(),
        phase,
        title: String::new(),
        tag: String::new(),
        started_at,
        ended_at: started_at + mins as i64 * 60,
        duration_seconds: mins * 60,
        completed,
    };

    // Day offset 0: "Today, Jan 15" for a record on Jan 15, 2026, 12:00 local.
    let now = at(2026, 1, 15, 12);
    let day_records = vec![
        mk(Phase::Hourglass, at(2026, 1, 15, 1), 25, true),
        mk(Phase::Hourglass, at(2026, 1, 15, 12) + 1800, 50, true), // 12:30
        mk(Phase::Hourglass, at(2026, 1, 15, 13), 25, false),        // started, no bucket
        mk(Phase::ShortBreak, at(2026, 1, 15, 5), 5, true),
    ];
    let s = period_summary(&day_records, Period::Day, 0, tz, now);
    assert_eq!(s.label, "Today, Jan 15");
    assert_eq!(s.buckets, vec![
        ("0".into(), 1),
        ("4".into(), 0),
        ("8".into(), 0),
        ("12".into(), 1),
        ("16".into(), 0),
        ("20".into(), 0),
    ]);
    assert_eq!((s.hourglasses_started, s.hourglasses_completed, s.hourglass_minutes), (3, 2, 75));
    assert_eq!((s.breaks_started, s.breaks_completed, s.break_minutes), (1, 1, 5));

    // Day offsets back: yesterday and a plain dated label.
    let s = period_summary(&day_records, Period::Day, -1, tz, now);
    assert_eq!(s.label, "Yesterday, Jan 14");
    assert_eq!(s.buckets.iter().map(|(_, v)| v).sum::<u64>(), 0);
    let s = period_summary(&day_records, Period::Day, -7, tz, now);
    assert_eq!(s.label, "Jan 8, 2026");

    // Week (Monday-based): Jan 15, 2026 is a Thursday → Jan 12–18.
    let week_records = vec![
        mk(Phase::Hourglass, at(2026, 1, 13, 9), 25, true),
        mk(Phase::Hourglass, at(2026, 1, 8, 9), 25, true), // previous week only
    ];
    let s = period_summary(&week_records, Period::Week, 0, tz, now);
    assert_eq!(s.label, "Jan 12–18, 2026");
    assert_eq!(s.buckets.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["M", "T", "W", "T", "F", "S", "S"]);
    assert_eq!(s.hourglasses_completed, 1, "the Jan 8 record is outside the current week");
    let s = period_summary(&week_records, Period::Week, -1, tz, now);
    assert_eq!(s.label, "Jan 5–11, 2026");
    assert_eq!(s.hourglasses_completed, 1);
    assert_eq!(s.buckets[3].1, 1, "Jan 8 is the Thursday bucket");

    // Month: November 2026 starts on a Sunday → buckets 1, 2, 9, 16, 23, 30.
    let month_now = at(2026, 11, 15, 12);
    let month_records = vec![
        mk(Phase::Hourglass, at(2026, 11, 3, 9), 25, true),
        mk(Phase::Hourglass, at(2026, 11, 3, 10), 25, false), // started only
    ];
    let s = period_summary(&month_records, Period::Month, 0, tz, month_now);
    assert_eq!(s.label, "November 2026");
    assert_eq!(s.buckets, vec![
        ("1".into(), 0),
        ("2".into(), 1),
        ("9".into(), 0),
        ("16".into(), 0),
        ("23".into(), 0),
        ("30".into(), 0),
    ]);
    assert_eq!((s.hourglasses_started, s.hourglasses_completed, s.hourglass_minutes), (2, 1, 25));
    let s = period_summary(&month_records, Period::Month, -1, tz, month_now);
    assert_eq!(s.label, "October 2026");

    // Year: 12 single-letter month buckets; the label is just the year.
    let s = period_summary(&month_records, Period::Year, 0, tz, now);
    assert_eq!(s.label, "2026");
    assert_eq!(
        s.buckets.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
        ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"]
    );
    assert_eq!(s.buckets[10].1, 1, "the Nov 3 record lands in the N bucket");
    let s = period_summary(&month_records, Period::Year, -1, tz, now);
    assert_eq!(s.label, "2025");

    // Silence unused-variable lint on PeriodSummary usage if the shape changes.
    let _ = std::mem::size_of::<PeriodSummary>();
}
