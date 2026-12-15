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
    calls: mpsc::UnboundedSender<(Instant, u64)>,
}

impl UpdatableDB for MockDb {
    async fn update_db(&self, db_min_age_secs: u64) -> Result<Option<Duration>, BoxError> {
        self.calls.send((Instant::now(), db_min_age_secs)).unwrap();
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

#[tokio::test(start_paused = true)]
async fn test_daemon_counts_its_runs_by_outcome() {
    let outcomes = [
        Outcome::Failed,
        Outcome::HeldBack(Duration::from_secs(10)),
        Outcome::Updated,
        Outcome::Failed,
    ];
    let runs = outcomes.len() + 1;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let db = web::Data::new(MockDb {
        outcomes: Mutex::new(outcomes.into()),
        calls: tx,
    });
    let metrics = Arc::new(Metrics::default());

    let daemon = tokio::spawn(start_db_update_daemon(db, 100, Some(metrics.clone())));

    for _ in 0..runs {
        rx.recv().await.unwrap();
    }

    // Less than the interval that the daemon sleeps after its last run, which is counted by then
    tokio::time::sleep(Duration::from_secs(1)).await;
    daemon.abort();

    // Only rendered with a database
    let source = common::source_without_credentials(common::CITY_VARIANT);
    let database = atlas_rs::init_db("tests-data/", source, false)
        .await
        .unwrap();
    let samples = common::metric_samples(&metrics.render(&database));

    for (outcome, count) in [("ok", 2.0), ("held_back", 1.0), ("failed", 2.0)] {
        let series = format!("atlas_database_update_runs_total{{outcome=\"{outcome}\"}}");

        assert_eq!(samples[&series], count, "{series}");
    }
}
