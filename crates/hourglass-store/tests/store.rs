//! Store round-trips (§10): settings, tags, sessions, snapshot, export; and
//! §14.8's delete-tag → sessions untagged.

use hourglass_core::phase::Phase;
use hourglass_core::stats::SessionRecord;
use hourglass_core::tags::Preset;
use hourglass_core::{Settings, TimerSnapshot};
use hourglass_store::Store;
use uuid::Uuid;

fn tmp_store() -> (Store, tempfile::TempDir) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = Store::open(&dir.path().join("test.db")).unwrap();
    (store, dir)
}

fn record(tag: &str) -> SessionRecord {
    SessionRecord {
        id: Uuid::new_v4(),
        phase: Phase::Hourglass,
        title: "Spec".into(),
        tag: tag.into(),
        started_at: 1_800_000_000,
        ended_at: 1_800_001_500,
        duration_seconds: 1500,
        completed: true,
    }
}

#[test]
fn settings_roundtrip() {
    let (store, _d) = tmp_store();
    let s = Settings {
        hourglass_minutes: 45,
        cycle_length: 6,
        commitment_mode: true,
        auto_start_hourglasses: true,
        ..Settings::default()
    };
    store.save_settings(&s).unwrap();
    assert_eq!(store.load_settings().unwrap(), s);
}

#[test]
fn tags_crud_reorder_and_untag_on_delete() {
    let (store, _d) = tmp_store();
    let defaults = store.tags().unwrap();
    assert_eq!(defaults.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Work", "Personal", "Study"]);

    let work = defaults[0].clone();
    let sessions = [record("Work"), record("Work"), record("Study")];
    for r in &sessions {
        store.insert_session(r).unwrap();
    }

    // Preset round-trip.
    let mut with_preset = work.clone();
    with_preset.preset = Some(Preset {
        hourglass_minutes: 50,
        short_break_minutes: 10,
        long_break_minutes: 20,
        cycle_length: 2,
        auto_start_breaks: true,
        auto_start_hourglasses: false,
    });
    store.insert_tag(&with_preset).unwrap();
    assert_eq!(store.tags().unwrap()[0].preset, with_preset.preset);

    // Reorder: Personal first.
    store.reorder_tags(&[defaults[1].id, defaults[0].id, defaults[2].id]).unwrap();
    assert_eq!(store.tags().unwrap()[0].title, "Personal");

    // §14.8: deleting Work leaves its sessions untagged; Study untouched.
    store.delete_tag(&work.id.to_string()).unwrap();
    let titles: Vec<String> = store.tags().unwrap().into_iter().map(|t| t.title).collect();
    assert_eq!(titles, ["Personal", "Study"]);
    let all = store.sessions(true).unwrap();
    assert_eq!(all.iter().filter(|r| r.tag == "Work").count(), 0);
    assert_eq!(all.iter().filter(|r| r.tag == "Study").count(), 1);
}

#[test]
fn sessions_list_toggle_delete_and_reset() {
    let (store, _d) = tmp_store();
    let mut incomplete = record("");
    incomplete.completed = false;
    store.insert_session(&record("Work")).unwrap();
    store.insert_session(&incomplete).unwrap();

    assert_eq!(store.sessions(true).unwrap().len(), 2);
    assert_eq!(store.sessions(false).unwrap().len(), 1, "default hides incomplete (§8.3)");

    let id = store.sessions(true).unwrap()[0].id.to_string();
    store.delete_session(&id).unwrap();
    assert_eq!(store.sessions(true).unwrap().len(), 1);

    assert_eq!(store.delete_all_sessions().unwrap(), 1);
    assert!(store.sessions(true).unwrap().is_empty());
}

#[test]
fn snapshot_roundtrip() {
    let (store, _d) = tmp_store();
    assert!(store.load_snapshot().unwrap().is_none());

    let snap = TimerSnapshot {
        phase: Phase::Hourglass,
        state: hourglass_core::SessionState::Running,
        remaining_seconds: 900,
        title: "Write spec".into(),
        tag: "Work".into(),
        session_index: 4,
        cycle_length: 4,
        will_complete_at: Some(1_800_000_900),
        started_at: Some(1_800_000_000),
        active_seconds: 600,
    };
    store.save_snapshot(&snap).unwrap();
    assert_eq!(store.load_snapshot().unwrap(), Some(snap));
    store.clear_snapshot().unwrap();
    assert!(store.load_snapshot().unwrap().is_none());
}

#[test]
fn export_all_contains_everything() {
    let (store, _d) = tmp_store();
    store.insert_session(&record("Work")).unwrap();
    store.save_settings(&Settings::default()).unwrap();
    let json = store.export_all().unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(v["settings"]["hourglassMinutes"].is_number());
    assert_eq!(v["tags"].as_array().unwrap().len(), 3);
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1);
}
