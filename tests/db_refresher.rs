mod common;

use actix_web::web;
use atlas_rs::BoxError;
use atlas_rs::db_refresher::{FAILURE_RETRY_INTERVAL, UpdatableDB, start_db_update_daemon};
use atlas_rs::metrics::Metrics;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio::time::{Duration, Instant};

/// What an update of `MockDb` does
enum Outcome {
    Updated,
    Failed,
    /// Not made, because the source may only be asked again after this time
    HeldBack(Duration),
}

struct MockDb {
    outcomes: Mutex<VecDeque<Outcome>>,
    /// How long each update takes, no time once there are none left
    run_times: Mutex<VecDeque<Duration>>,
    calls: mpsc::UnboundedSender<(Instant, u64)>,
}

impl UpdatableDB for MockDb {
    async fn update_db(&self, db_min_age_secs: u64) -> Result<Option<Duration>, BoxError> {
        self.calls.send((Instant::now(), db_min_age_secs)).unwrap();

        let run_time = self.run_times.lock().unwrap().pop_front();
        if let Some(run_time) = run_time {
            tokio::time::sleep(run_time).await;
        }

        match self.outcomes.lock().unwrap().pop_front() {
            Some(Outcome::Failed) => Err("update failed".into()),
            Some(Outcome::HeldBack(left)) => Ok(Some(left)),
            Some(Outcome::Updated) | None => Ok(None),
        }
    }
}

/// The times between the updates that a daemon with this interval makes of a database whose
/// updates have these outcomes
async fn waits(interval: u64, outcomes: impl Into<VecDeque<Outcome>>) -> Vec<Duration> {
    let outcomes = outcomes.into();
    let updates = outcomes.len() + 1;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let db = web::Data::new(MockDb {
        outcomes: Mutex::new(outcomes),
        run_times: Mutex::default(),
        calls: tx,
    });

    let daemon = tokio::spawn(start_db_update_daemon(db, interval, None));
    let mut calls = Vec::new();

    for _ in 0..updates {
        let (called_at, min_age) = rx.recv().await.unwrap();

        assert_eq!(min_age, interval);
        calls.push(called_at);
    }
    daemon.abort();

    calls.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

#[tokio::test(start_paused = true)]
async fn test_daemon_schedules_updates() {
    let waits = waits(100, [Outcome::Failed, Outcome::Updated, Outcome::Updated]).await;

    // Failure retries sooner, success waits for the full interval
    assert_eq!(
        waits,
        [
            FAILURE_RETRY_INTERVAL,
            Duration::from_secs(100),
            Duration::from_secs(100)
        ]
    );
}

/// An update that is held back for a part of the interval is made when that time is over. One
/// that is held back for longer is looked at again when the interval is over, as it always was.
#[tokio::test(start_paused = true)]
async fn test_daemon_does_not_wait_longer_than_an_update_is_held_back() {
    const HOUR: Duration = Duration::from_secs(60 * 60);
    const DAY: u64 = 24 * 60 * 60;

    let waits = waits(
        DAY,
        [
            Outcome::HeldBack(HOUR),
            Outcome::Updated,
            Outcome::HeldBack(Duration::from_millis(1)),
            Outcome::HeldBack(100 * HOUR),
            Outcome::HeldBack(24 * HOUR),
            Outcome::Failed,
            Outcome::HeldBack(23 * HOUR + 55 * Duration::from_secs(60)),
            Outcome::Updated,
        ],
    )
    .await;

    assert_eq!(
        waits,
        [
            HOUR,
            24 * HOUR,
            Duration::from_millis(1),
            24 * HOUR,
            24 * HOUR,
            FAILURE_RETRY_INTERVAL,
            23 * HOUR + 55 * Duration::from_secs(60),
            24 * HOUR,
        ]
    );
}

/// Each run is counted with the time it took, from its start until it ended. The clock is
/// paused, so a run takes exactly the time that the mock waits.
#[tokio::test(start_paused = true)]
async fn test_daemon_counts_its_runs_and_their_durations_by_outcome() {
    let ms = Duration::from_millis;
    let outcomes = [
        Outcome::Failed,
        Outcome::HeldBack(Duration::from_secs(10)),
        Outcome::Updated,
        Outcome::Failed,
    ];
    // The last run finds the database current
    let run_times = [ms(300), Duration::ZERO, ms(40_000), ms(7_000), ms(200)];
    let runs = run_times.len();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let db = web::Data::new(MockDb {
        outcomes: Mutex::new(outcomes.into()),
        run_times: Mutex::new(run_times.into()),
        calls: tx,
    });
    let metrics = Arc::new(Metrics::default());

    let daemon = tokio::spawn(start_db_update_daemon(db, 100, Some(metrics.clone())));

    for _ in 0..runs {
        rx.recv().await.unwrap();
    }

    // More than the last run takes, less than the interval that the daemon sleeps after it
    tokio::time::sleep(Duration::from_secs(1)).await;
    daemon.abort();

    // Only rendered with a database
    let source = common::source_without_credentials(common::CITY_VARIANT);
    let database = atlas_rs::init_db("tests-data/", source, false)
        .await
        .unwrap();
    let samples = common::metric_samples(&metrics.render(&database));

    for (outcome, count, sum) in [
        ("ok", 2.0, 40.2),
        ("held_back", 1.0, 0.0),
        ("failed", 2.0, 7.3),
    ] {
        let runs = format!("atlas_database_update_runs_total{{outcome=\"{outcome}\"}}");
        let label = format!("{{outcome=\"{outcome}\"}}");

        assert_eq!(samples[&runs], count, "{runs}");
        assert_eq!(
            samples[&format!("atlas_database_update_duration_seconds_count{label}")],
            count,
            "{outcome}"
        );
        assert_eq!(
            samples[&format!("atlas_database_update_duration_seconds_sum{label}")],
            sum,
            "{outcome}"
        );
    }

    // Cumulative: a run counts in each bucket that its time is not above
    for (outcome, le, count) in [
        ("held_back", "0.01", 1.0),
        ("ok", "0.1", 0.0),
        ("ok", "0.25", 1.0),
        ("ok", "25", 1.0),
        ("ok", "50", 2.0),
        ("ok", "+Inf", 2.0),
        ("failed", "0.25", 0.0),
        ("failed", "0.5", 1.0),
        ("failed", "5", 1.0),
        ("failed", "10", 2.0),
        ("failed", "1000", 2.0),
    ] {
        let bucket = format!(
            "atlas_database_update_duration_seconds_bucket{{outcome=\"{outcome}\",le=\"{le}\"}}"
        );

        assert_eq!(samples[&bucket], count, "{bucket}");
    }
}

/// A run shows while it is in progress, with the time it started, so a long download is seen
/// before it ends. The clock of the run is paused, the time it started is the real one.
#[tokio::test(start_paused = true)]
async fn test_daemon_shows_a_run_while_it_is_in_progress() {
    let source = common::source_without_credentials(common::CITY_VARIANT);
    let database = atlas_rs::init_db("tests-data/", source, false)
        .await
        .unwrap();
    let metrics = Arc::new(Metrics::default());
    let scrape = || common::metric_samples(&metrics.render(&database));
    let unix_now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
    };

    let before_start = scrape();
    assert_eq!(before_start["atlas_database_update_in_progress"], 0.0);
    assert_eq!(
        before_start["atlas_database_update_started_timestamp_seconds"],
        0.0
    );

    let (tx, mut rx) = mpsc::unbounded_channel();
    let db = web::Data::new(MockDb {
        outcomes: Mutex::new([Outcome::Updated].into()),
        run_times: Mutex::new([Duration::from_secs(40)].into()),
        calls: tx,
    });
    // Down to the millisecond, as the time is kept
    let started_after = unix_now().as_millis() as f64 / 1e3;

    let daemon = tokio::spawn(start_db_update_daemon(db, 100, Some(metrics.clone())));
    rx.recv().await.unwrap();

    // The run waits 40 seconds before it ends
    let during = scrape();
    let started = during["atlas_database_update_started_timestamp_seconds"];
    assert_eq!(during["atlas_database_update_in_progress"], 1.0);
    assert!(
        (started_after..=unix_now().as_secs_f64()).contains(&started),
        "{started}"
    );
    assert_eq!(
        during[r#"atlas_database_update_runs_total{outcome="ok"}"#],
        0.0
    );

    tokio::time::sleep(Duration::from_secs(41)).await;
    daemon.abort();

    let after = scrape();
    assert_eq!(after["atlas_database_update_in_progress"], 0.0);
    assert_eq!(
        after["atlas_database_update_started_timestamp_seconds"],
        started
    );
    assert_eq!(
        after[r#"atlas_database_update_runs_total{outcome="ok"}"#],
        1.0
    );
    assert_eq!(
        after[r#"atlas_database_update_duration_seconds_sum{outcome="ok"}"#],
        40.0
    );
}
