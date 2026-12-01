//! Statistics (§8): record schema, aggregates, streaks, exports. Pure
//! functions over `&[SessionRecord]`; the store just persists rows.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::phase::Phase;
use crate::time::{civil_from_days, day_start, days_from_civil, iso8601_utc, local_day, weekday_m0};

/// Persisted record (§8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: Uuid,
    pub phase: Phase,
    /// Hourglass sessions only; breaks record `""`.
    pub title: String,
    /// Tag title at completion time; `""` if untagged. Breaks: `""`.
    pub tag: String,
    pub started_at: i64,
    pub ended_at: i64,
    /// Completed length: the configured session length when completed; the
    /// active (running) seconds when incomplete.
    pub duration_seconds: u32,
    pub completed: bool,
}

impl SessionRecord {
    pub fn is_hourglass(&self) -> bool {
        self.phase == Phase::Hourglass
    }

    /// Rebuild the raw record from the wire DTO (ISO timestamps are
    /// second-granular, so this is lossless).
    pub fn from_dto(d: &SessionRecordDto) -> Option<Self> {
        Some(Self {
            id: d.id,
            phase: d.phase,
            title: d.title.clone(),
            tag: d.tag.clone(),
            started_at: crate::time::parse_iso8601_utc(&d.started_at)?,
            ended_at: crate::time::parse_iso8601_utc(&d.ended_at)?,
            duration_seconds: d.duration_seconds,
            completed: d.completed,
        })
    }
}

/// §8.1 wire shape (ISO 8601 timestamps, camelCase).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecordDto {
    pub id: Uuid,
    pub phase: Phase,
    pub title: String,
    pub tag: String,
    pub started_at: String,
    pub ended_at: String,
    pub duration_seconds: u32,
    pub completed: bool,
}

impl From<&SessionRecord> for SessionRecordDto {
    fn from(r: &SessionRecord) -> Self {
        Self {
            id: r.id,
            phase: r.phase,
            title: r.title.clone(),
            tag: r.tag.clone(),
            started_at: iso8601_utc(r.started_at),
            ended_at: iso8601_utc(r.ended_at),
            duration_seconds: r.duration_seconds,
            completed: r.completed,
        }
    }
}

impl From<SessionRecord> for SessionRecordDto {
    fn from(r: SessionRecord) -> Self {
        Self::from(&r)
    }
}

/// Chart periods (§8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Day,
    Week,
    Month,
    Year,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// Number of completed Hourglasses.
    Count,
    /// Total focus minutes.
    Time,
}

/// One chart bucket, keyed by its local start (unix seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    pub start_unix: i64,
    pub value: u64,
}

/// Aggregate completed Hourglasses (§8.2) over local-calendar buckets.
/// Buckets with zero value are omitted (hosts render gaps as zero).
pub fn aggregate(records: &[SessionRecord], metric: Metric, period: Period, tz: i64) -> Vec<Bucket> {
    let mut map: std::collections::BTreeMap<i64, u64> = Default::default();
    for r in records.iter().filter(|r| r.completed && r.is_hourglass()) {
        let day = local_day(r.started_at, tz);
        let bucket_start = match period {
            Period::Day => day_start(day, tz),
            Period::Week => day_start(day - weekday_m0(day), tz),
            Period::Month => {
                let (y, m, _) = civil_from_days(day);
                day_start(days_from_civil(y, m, 1), tz)
            }
            Period::Year => {
                let (y, _, _) = civil_from_days(day);
                day_start(days_from_civil(y, 1, 1), tz)
            }
        };
        let add = match metric {
            Metric::Count => 1,
            Metric::Time => r.duration_seconds as u64 / 60,
        };
        *map.entry(bucket_start).or_insert(0) += add;
    }
    map.into_iter().map(|(start_unix, value)| Bucket { start_unix, value }).collect()
}

/// §8.5, pinned semantics: streak survives a gap of ≤3 local days between
/// focus-days; `current` is 0 when the latest focus-day is more than 3 days
/// before `today_unix` (local).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Streak {
    pub current: u32,
    pub longest: u32,
}

pub fn streak(records: &[SessionRecord], tz: i64, today_unix: i64) -> Streak {
    let mut days: Vec<i64> = records
        .iter()
        .filter(|r| r.completed && r.is_hourglass())
        .map(|r| local_day(r.started_at, tz))
        .collect();
    days.sort_unstable();
    days.dedup();
    if days.is_empty() {
        return Streak { current: 0, longest: 0 };
    }

    let gap_ok = |a: i64, b: i64| b - a <= 3;

    let mut longest = 1u32;
    let mut run = 1u32;
    for w in days.windows(2) {
        run = if gap_ok(w[0], w[1]) { run + 1 } else { 1 };
        longest = longest.max(run);
    }

    let last = *days.last().unwrap();
    let today = local_day(today_unix, tz);
    let current = if today - last > 3 { 0 } else { run_ending_at(&days, last) };
    Streak { current, longest }
}

fn run_ending_at(days: &[i64], last: i64) -> u32 {
    let mut run = 0u32;
    let mut prev: Option<i64> = None;
    for &d in days.iter().rev() {
        match prev {
            Some(p) if d >= last || p - d > 3 => break,
            Some(_) => run += 1,
            None if d == last => run = 1,
            None => break,
        }
        prev = Some(d);
    }
    run
}

/// CSV export (§8.6): one row per session, RFC-4180-quoted fields.
pub fn export_csv(records: &[SessionRecord]) -> String {
    let mut out = String::from("id,phase,title,tag,startedAt,endedAt,durationSeconds,completed\n");
    for r in records.iter().filter(|r| r.completed) {
        let row = [
            r.id.to_string(),
            r.phase.id().to_string(),
            r.title.clone(),
            r.tag.clone(),
            iso8601_utc(r.started_at),
            iso8601_utc(r.ended_at),
            r.duration_seconds.to_string(),
            "true".into(),
        ];
        out.push_str(&row.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    out
}

fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Plain-text timesheet export (§8.6), chronological, local times.
pub fn export_text(records: &[SessionRecord], tz: i64) -> String {
    let mut sorted: Vec<&SessionRecord> = records.iter().filter(|r| r.completed).collect();
    sorted.sort_by_key(|r| r.started_at);
    let mut out = String::from("Hourglass sessions\n==================\n\n");
    let mut total_secs: u64 = 0;
    for r in &sorted {
        if r.is_hourglass() {
            total_secs += r.duration_seconds as u64;
        }
        let local_start = r.started_at + tz;
        let local_end = r.ended_at + tz;
        let (y, m, d) = civil_from_days(local_start.div_euclid(86_400));
        let t0 = local_start.rem_euclid(86_400);
        let t1 = local_end.rem_euclid(86_400);
        let title = if r.title.is_empty() { r.phase.human().to_string() } else { format!("\"{}\"", r.title) };
        let tag = if r.tag.is_empty() { String::new() } else { format!(" [{}]", r.tag) };
        out.push_str(&format!(
            "{y:04}-{m:02}-{d:02}  {:02}:{:02}–{:02}:{:02}  {:>4}m  {title}{tag}\n",
            t0 / 3600,
            (t0 / 60) % 60,
            t1 / 3600,
            (t1 / 60) % 60,
            r.duration_seconds / 60,
        ));
    }
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let count = sorted.iter().filter(|r| r.is_hourglass()).count();
    out.push_str(&format!("\nTotal focus: {hours}h {mins:02}m across {count} hourglasses\n"));
    out
}

/// ICS calendar export (§9 portable equivalent): one VEVENT per completed
/// Hourglass.
pub fn export_ics(records: &[SessionRecord]) -> String {
    fn dt(secs: i64) -> String {
        let days = secs.div_euclid(86_400);
        let tod = secs.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", tod / 3600, (tod / 60) % 60, tod % 60)
    }
    let mut out = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//hourglass//Hourglass//EN\r\nCALSCALE:GREGORIAN\r\n",
    );
    for r in records.iter().filter(|r| r.completed && r.is_hourglass()) {
        let title = if r.title.is_empty() { "Hourglass".to_string() } else { r.title.clone() };
        out.push_str("BEGIN:VEVENT\r\n");
        out.push_str(&format!("UID:{}@hourglass\r\n", r.id));
        out.push_str(&format!("DTSTAMP:{}\r\n", dt(r.ended_at)));
        out.push_str(&format!("DTSTART:{}\r\n", dt(r.started_at)));
        out.push_str(&format!("DTEND:{}\r\n", dt(r.ended_at)));
        out.push_str(&format!("SUMMARY:{}\r\n", title.replace([';', '\\', ',', '\n', '\r'], " ")));
        if !r.tag.is_empty() {
            out.push_str(&format!("CATEGORIES:{}\r\n", r.tag.replace([';', ',', '\n', '\r'], " ")));
        }
        out.push_str("END:VEVENT\r\n");
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

/// §8.2 period navigation: one browsable window (Day/Week/Month/Year) with
/// `offset` steps back from the current period, its chart buckets, and the
/// Hourglasses/Breaks started/completed/minutes breakdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodSummary {
    pub label: String,
    pub buckets: Vec<(String, u64)>,
    pub hourglasses_started: usize,
    pub hourglasses_completed: usize,
    pub hourglass_minutes: u64,
    pub breaks_started: usize,
    pub breaks_completed: usize,
    pub break_minutes: u64,
}

const MONTH_ABBR: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTH_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// One browsable statistics window (§8.2). `offset` 0 is the current local
/// period, -1 the previous one; positive offsets are allowed.
pub fn period_summary(
    records: &[SessionRecord],
    period: Period,
    offset: i32,
    tz: i64,
    now_unix: i64,
) -> PeriodSummary {
    let today = local_day(now_unix, tz);
    let (start_day, end_day) = match period {
        Period::Day => {
            let target = today + offset as i64;
            (target, target + 1)
        }
        Period::Week => {
            let start = today - weekday_m0(today) + offset as i64 * 7;
            (start, start + 7)
        }
        Period::Month => {
            let (y, m, _) = civil_from_days(today);
            let total = y * 12 + m as i64 - 1 + offset as i64;
            let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            (days_from_civil(y, m, 1), days_from_civil(ny, nm, 1))
        }
        Period::Year => {
            let (y, _, _) = civil_from_days(today);
            let y = y + offset as i64;
            (days_from_civil(y, 1, 1), days_from_civil(y + 1, 1, 1))
        }
    };
    let win_start = day_start(start_day, tz);
    let win_end = day_start(end_day, tz);
    let in_window = |r: &SessionRecord| r.started_at >= win_start && r.started_at < win_end;

    let label = match period {
        Period::Day => {
            let (_, m, d) = civil_from_days(start_day);
            if start_day == today {
                format!("Today, {} {}", MONTH_ABBR[(m - 1) as usize], d)
            } else if start_day == today - 1 {
                format!("Yesterday, {} {}", MONTH_ABBR[(m - 1) as usize], d)
            } else {
                format!("{} {}, {}", MONTH_ABBR[(m - 1) as usize], d, civil_from_days(start_day).0)
            }
        }
        Period::Week => {
            let (y0, m0, d0) = civil_from_days(start_day);
            let (y1, m1, d1) = civil_from_days(end_day - 1);
            if y0 == y1 && m0 == m1 {
                format!("{} {}–{}, {}", MONTH_ABBR[(m0 - 1) as usize], d0, d1, y0)
            } else if y0 == y1 {
                format!("{} {}–{} {}, {}", MONTH_ABBR[(m0 - 1) as usize], d0, MONTH_ABBR[(m1 - 1) as usize], d1, y0)
            } else {
                format!(
                    "{} {}, {}–{} {}, {}",
                    MONTH_ABBR[(m0 - 1) as usize],
                    d0,
                    y0,
                    MONTH_ABBR[(m1 - 1) as usize],
                    d1,
                    y1
                )
            }
        }
        Period::Month => {
            let (_, m, _) = civil_from_days(start_day);
            format!("{} {}", MONTH_FULL[(m - 1) as usize], civil_from_days(start_day).0)
        }
        Period::Year => civil_from_days(start_day).0.to_string(),
    };

    // Bucket windows as (start_unix, end_unix_exclusive) plus pinned labels.
    let mut buckets: Vec<((i64, i64), String)> = Vec::new();
    match period {
        Period::Day => {
            for h in [0i64, 4, 8, 12, 16, 20] {
                let s = win_start + h * 3600;
                buckets.push(((s, s + 4 * 3600), h.to_string()));
            }
        }
        Period::Week => {
            for (i, l) in ["M", "T", "W", "T", "F", "S", "S"].into_iter().enumerate() {
                let s = day_start(start_day + i as i64, tz);
                buckets.push(((s, s + 86_400), l.to_string()));
            }
        }
        Period::Month => {
            let mut b = start_day;
            loop {
                let (_, _, dom) = civil_from_days(b);
                buckets.push(((day_start(b, tz), 0), dom.to_string()));
                let w = weekday_m0(b);
                let next = if w == 0 { b + 7 } else { b + (7 - w) };
                if next >= end_day {
                    break;
                }
                b = next;
            }
            // Each bucket runs to the start of the next; the last to month end.
            for i in 0..buckets.len() - 1 {
                buckets[i].0 .1 = buckets[i + 1].0 .0;
            }
            let last = buckets.len() - 1;
            buckets[last].0 .1 = win_end;
        }
        Period::Year => {
            let y = civil_from_days(start_day).0;
            for (i, l) in ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"]
                .into_iter()
                .enumerate()
            {
                let m = i as u32 + 1;
                let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
                let s = day_start(days_from_civil(y, m, 1), tz);
                let e = day_start(days_from_civil(ny, nm, 1), tz);
                buckets.push(((s, e), l.to_string()));
            }
        }
    }

    let mut values = vec![0u64; buckets.len()];
    let mut s = PeriodSummary {
        label,
        buckets: buckets.iter().map(|(_, l)| (l.clone(), 0)).collect(),
        hourglasses_started: 0,
        hourglasses_completed: 0,
        hourglass_minutes: 0,
        breaks_started: 0,
        breaks_completed: 0,
        break_minutes: 0,
    };
    for r in records.iter().filter(|r| in_window(r)) {
        let t = r.started_at;
        if r.is_hourglass() {
            s.hourglasses_started += 1;
            if r.completed {
                s.hourglasses_completed += 1;
                s.hourglass_minutes += r.duration_seconds as u64 / 60;
                if let Some(i) = buckets.iter().position(|(w, _)| t >= w.0 && t < w.1) {
                    values[i] += 1;
                }
            }
        } else if r.phase.is_break() {
            s.breaks_started += 1;
            if r.completed {
                s.breaks_completed += 1;
                s.break_minutes += r.duration_seconds as u64 / 60;
            }
        }
    }
    for (b, v) in s.buckets.iter_mut().zip(values) {
        b.1 = v;
    }
    s
}
