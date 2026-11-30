//! Catch-up policy (`Skip`, `OnceWithin`, `All`) and `America/Chicago` spring/autumn DST tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use liberado_common::UtcStamp;
use tokio::sync::mpsc;

use crate::{
    CatchUpSettings, CronEventSource, MechanicalJob, Schedule, ScheduleCatchUp, ScheduleCursorStore,
};

struct MemoryCursorStore {
    map: Mutex<HashMap<String, UtcStamp>>,
}

impl MemoryCursorStore {
    fn with_entries(entries: Vec<(&str, UtcStamp)>) -> Arc<Self> {
        let mut map = HashMap::new();
        for (k, v) in entries {
            map.insert(k.to_string(), v);
        }
        Arc::new(Self {
            map: Mutex::new(map),
        })
    }

    fn get(&self, name: &str) -> Option<UtcStamp> {
        self.map.lock().unwrap().get(name).copied()
    }
}

impl ScheduleCursorStore for MemoryCursorStore {
    fn ensure(&self, schedule: &str, now: UtcStamp) -> UtcStamp {
        let mut guard = self.map.lock().unwrap();
        if let Some(at) = guard.get(schedule) {
            return *at;
        }
        guard.insert(schedule.to_string(), now);
        now
    }

    fn record(&self, schedule: &str, fire: UtcStamp) {
        let mut guard = self.map.lock().unwrap();
        let entry = guard.entry(schedule.to_string()).or_insert(fire);
        if fire > *entry {
            *entry = fire;
        }
    }
}

fn utc(y: i16, mo: i8, d: i8, h: i8, mi: i8, s: i8) -> UtcStamp {
    UtcStamp::from_civil_utc(y, mo, d, h, mi, s).unwrap()
}

fn make_schedule(
    name: &str,
    cron_expr: &str,
    zone: Option<&str>,
    job: Option<&str>,
    catch_up: Option<ScheduleCatchUp>,
) -> Schedule {
    Schedule {
        name: name.into(),
        cron_expr: cron_expr.into(),
        eval_timezone: zone.map(str::to_string),
        goal: "test goal".into(),
        pool: None,
        profile: None,
        deliver: None,
        max_turns: None,
        job: job.map(|kind| MechanicalJob {
            kind: kind.into(),
            ..MechanicalJob::default()
        }),
        direct: None,
        catch_up,
    }
}

#[test]
fn non_reminder_schedule_honors_once_within_skip_and_all_on_boot() {
    // Daemon stopped at 08:58 UTC, restarted at 11:05 UTC.
    // Hourly schedule at :00 missed 09:00, 10:00, and 11:00.
    let stopped_at = utc(2026, 6, 15, 8, 58, 0);
    let restarted_at = utc(2026, 6, 15, 11, 5, 0);

    let store = MemoryCursorStore::with_entries(vec![
        ("goal-skip", stopped_at),
        ("goal-once", stopped_at),
        ("goal-all", stopped_at),
        ("alive-default", stopped_at),
    ]);

    let source = CronEventSource::new(vec![
        make_schedule(
            "goal-skip",
            "0 0 * * * * *",
            None,
            None,
            Some(ScheduleCatchUp::Skip),
        ),
        make_schedule(
            "goal-once",
            "0 0 * * * * *",
            None,
            Some("git-snapshot"),
            Some(ScheduleCatchUp::OnceWithin(SignedDuration::from_hours(6))),
        ),
        make_schedule(
            "goal-all",
            "0 0 * * * * *",
            None,
            None,
            Some(ScheduleCatchUp::All),
        ),
        make_schedule(
            "alive-default",
            "0 0 * * * * *",
            None,
            Some("dead-man-ping"),
            None,
        ),
    ])
    .unwrap()
    .with_catch_up(CatchUpSettings {
        window: SignedDuration::from_hours(6),
        max_per_boot: 20,
        store: store.clone(),
        floor: Arc::new(Mutex::new(HashMap::new())),
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    assert!(source.run_boot_catch_up(restarted_at, &tx));

    let mut fired: Vec<(String, String, bool)> = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        let name = ev.source.strip_prefix("cron:").unwrap().to_string();
        let prefix = format!("cron:{name}:");
        let fire_at = ev.correlation_id.strip_prefix(&prefix).unwrap().to_string();
        let is_cu = ev.payload.data["catch_up"].as_bool().unwrap_or(false);
        fired.push((name, fire_at, is_cu));
    }

    // goal-skip must NOT fire on catch-up.
    assert!(!fired.iter().any(|(n, _, _)| n == "goal-skip"));

    // goal-once (non-reminder git-snapshot with OnceWithin) fires latest missed (11:00Z) once.
    let once_fires: Vec<_> = fired.iter().filter(|(n, _, _)| n == "goal-once").collect();
    assert_eq!(once_fires.len(), 1);
    assert_eq!(once_fires[0].1, "2026-06-15T11:00:00+00:00");
    assert!(once_fires[0].2);
    assert_eq!(store.get("goal-once"), Some(utc(2026, 6, 15, 11, 0, 0)));

    // goal-all (non-reminder model schedule with All) fires 09:00Z, 10:00Z, 11:00Z in order.
    let all_fires: Vec<_> = fired
        .iter()
        .filter(|(n, _, _)| n == "goal-all")
        .map(|(_, ts, _)| ts.as_str())
        .collect();
    assert_eq!(
        all_fires,
        vec![
            "2026-06-15T09:00:00+00:00",
            "2026-06-15T10:00:00+00:00",
            "2026-06-15T11:00:00+00:00",
        ]
    );
    assert_eq!(store.get("goal-all"), Some(utc(2026, 6, 15, 11, 0, 0)));

    // dead-man-ping defaults to OnceWithin and fires 11:00Z once.
    let alive_fires: Vec<_> = fired
        .iter()
        .filter(|(n, _, _)| n == "alive-default")
        .collect();
    assert_eq!(alive_fires.len(), 1);
    assert_eq!(alive_fires[0].1, "2026-06-15T11:00:00+00:00");

    // Re-running boot catch-up at 11:06Z must NOT duplicate any fire because cursors advanced.
    assert!(source.run_boot_catch_up(utc(2026, 6, 15, 11, 6, 0), &tx));
    assert!(
        rx.try_recv().is_err(),
        "second boot must not re-fire already caught-up instants"
    );
}

#[test]
fn chicago_spring_forward_dst_keeps_civil_clock_and_catches_up_cleanly() {
    // 2026-03-08 is US Spring Forward in America/Chicago: 01:59:59 CST (-06) -> 03:00:00 CDT (-05).
    // 09:00 local must be 15:00Z on March 7 (CST) and 14:00Z on March 8 (CDT) — 23 hours apart.
    let start = utc(2026, 3, 7, 12, 0, 0);
    let fires =
        crate::next_fires_zoned_after("0 0 9 * * * *", "America/Chicago", 2, start).unwrap();
    assert_eq!(fires.len(), 2);
    assert_eq!(fires[0].utc, utc(2026, 3, 7, 15, 0, 0));
    assert_eq!(fires[1].utc, utc(2026, 3, 8, 14, 0, 0));

    // A 02:30 local schedule falls inside the nonexistent spring gap (02:00..02:59).
    // Must not panic or duplicate across March 7 -> March 9.
    let gap_fires = crate::next_fires_zoned_after(
        "0 30 2 * * * *",
        "America/Chicago",
        3,
        utc(2026, 3, 7, 0, 0, 0),
    )
    .unwrap();
    assert_eq!(gap_fires.len(), 3);
    assert!(gap_fires[0].utc < gap_fires[1].utc);
    assert!(gap_fires[1].utc < gap_fires[2].utc);

    // Outage across 09:00 CDT on spring-forward morning: stopped 13:55Z (08:55 CDT),
    // restarted 14:05Z (09:05 CDT) -> catches up 14:00Z once.
    let store = MemoryCursorStore::with_entries(vec![("morning", utc(2026, 3, 8, 13, 55, 0))]);
    let source = CronEventSource::new(vec![make_schedule(
        "morning",
        "0 0 9 * * * *",
        Some("America/Chicago"),
        None,
        Some(ScheduleCatchUp::OnceWithin(SignedDuration::from_hours(2))),
    )])
    .unwrap()
    .with_catch_up(CatchUpSettings {
        window: SignedDuration::from_hours(2),
        max_per_boot: 20,
        store,
        floor: Arc::new(Mutex::new(HashMap::new())),
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    assert!(source.run_boot_catch_up(utc(2026, 3, 8, 14, 5, 0), &tx));
    let ev = rx.try_recv().expect("missed 09:00 CDT must catch up");
    assert_eq!(ev.correlation_id, "cron:morning:2026-03-08T14:00:00+00:00");
    assert!(rx.try_recv().is_err());
}

#[test]
fn chicago_autumn_fall_back_dst_keeps_civil_clock_and_never_double_fires_fold() {
    // 2026-11-01 is US Fall Back in America/Chicago: 01:59:59 CDT (-05) -> 01:00:00 CST (-06).
    // 09:00 local must be 14:00Z on Oct 31 (CDT) and 15:00Z on Nov 1 (CST) — 25 hours apart.
    let start = utc(2026, 10, 31, 12, 0, 0);
    let fires =
        crate::next_fires_zoned_after("0 0 9 * * * *", "America/Chicago", 2, start).unwrap();
    assert_eq!(fires.len(), 2);
    assert_eq!(fires[0].utc, utc(2026, 10, 31, 14, 0, 0));
    assert_eq!(fires[1].utc, utc(2026, 11, 1, 15, 0, 0));

    // A 01:30 local schedule falls in the repeated hour (01:30 CDT = 06:30Z AND 01:30 CST = 07:30Z).
    // It must fire ONCE on Nov 1 (not twice in the same night) and next on Nov 2 (07:30Z).
    let fold_fires = crate::next_fires_zoned_after(
        "0 30 1 * * * *",
        "America/Chicago",
        2,
        utc(2026, 11, 1, 5, 0, 0),
    )
    .unwrap();
    assert_eq!(fold_fires.len(), 2);
    // First fire is on Nov 1 (06:30Z, first occurrence of 01:30); second is Nov 2 (07:30Z CST).
    assert_eq!(fold_fires[0].utc, utc(2026, 11, 1, 6, 30, 0));
    assert_eq!(fold_fires[1].utc, utc(2026, 11, 2, 7, 30, 0));

    // Outage spanning the entire fall-back fold (05:50Z = 00:50 CDT to 08:15Z = 02:15 CST):
    // Even under ScheduleCatchUp::All, 01:30 fires only ONCE for Nov 1!
    let store = MemoryCursorStore::with_entries(vec![("fold-job", utc(2026, 11, 1, 5, 50, 0))]);
    let source = CronEventSource::new(vec![make_schedule(
        "fold-job",
        "0 30 1 * * * *",
        Some("America/Chicago"),
        None,
        Some(ScheduleCatchUp::All),
    )])
    .unwrap()
    .with_catch_up(CatchUpSettings {
        window: SignedDuration::from_hours(6),
        max_per_boot: 20,
        store,
        floor: Arc::new(Mutex::new(HashMap::new())),
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    assert!(source.run_boot_catch_up(utc(2026, 11, 1, 8, 15, 0), &tx));
    let ev = rx.try_recv().expect("missed 01:30 must fire once");
    assert_eq!(ev.correlation_id, "cron:fold-job:2026-11-01T06:30:00+00:00");
    assert!(
        rx.try_recv().is_err(),
        "repeated fall-back hour must not double-fire on catch-up"
    );
}

#[test]
fn boot_catch_up_does_not_advance_cursor_when_receiver_is_closed() {
    let initial = utc(2026, 11, 10, 8, 0, 0);
    let store = MemoryCursorStore::with_entries(vec![("daily", initial)]);
    let source = CronEventSource::new(vec![make_schedule(
        "daily",
        "0 0 9 * * * *",
        Some("UTC"),
        None,
        Some(ScheduleCatchUp::OnceWithin(SignedDuration::from_hours(6))),
    )])
    .unwrap()
    .with_catch_up(CatchUpSettings {
        window: SignedDuration::from_hours(6),
        max_per_boot: 20,
        store: store.clone(),
        floor: Arc::new(Mutex::new(HashMap::new())),
    });

    let (tx, rx) = mpsc::unbounded_channel();
    drop(rx);
    assert!(!source.run_boot_catch_up(utc(2026, 11, 10, 10, 0, 0), &tx));
    assert_eq!(
        store.get("daily"),
        Some(initial),
        "cursor must remain unchanged when event send fails"
    );
}
