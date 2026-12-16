use crate::BoxError;
use crate::metrics::{Metrics, UpdateOutcome};
use actix_web::web;
use std::future::Future;
use std::sync::Arc;
use tokio::time::{Duration, Instant, sleep};

pub const FAILURE_RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);

pub trait UpdatableDB: Send + Sync {
    /// Looks for a newer database than one that is `db_min_age_secs` old and installs it.
    ///
    /// Returns a time if the update was not made because its source may only be asked again
    /// once that time is over, and the update is to be made then.
    fn update_db(
        &self,
        db_min_age_secs: u64,
    ) -> impl Future<Output = Result<Option<Duration>, BoxError>> + Send;
}

/// Updates the database every `interval` seconds, the first time at once. If metrics are
/// enabled, `metrics` show a run while it is in progress, and count it with the time it took.
pub async fn start_db_update_daemon(
    data: web::Data<impl UpdatableDB>,
    interval: u64,
    metrics: Option<Arc<Metrics>>,
) {
    let success_update_sleep = Duration::from_secs(interval);

    loop {
        println!("Checking for database updates...");

        if let Some(metrics) = &metrics {
            metrics.record_update_start();
        }

        let started = Instant::now();
        let result = data.update_db(interval).await;
        let took = started.elapsed();

        let (duration, outcome) = match result {
            Ok(None) => (success_update_sleep, UpdateOutcome::Ok),
            // Held back for less than an interval: the update is made when that time is over,
            // and not a whole interval later
            Ok(Some(left)) => (left.min(success_update_sleep), UpdateOutcome::HeldBack),
            Err(error) => {
                println!("Failed to update database: {error}");
                (FAILURE_RETRY_INTERVAL, UpdateOutcome::Failed)
            }
        };

        if let Some(metrics) = &metrics {
            metrics.record_update_run(outcome, took);
        }

        println!("Updater sleeping for {duration:?}");
        sleep(duration).await;
    }
}
