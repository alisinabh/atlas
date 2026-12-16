//! Prometheus metrics of the lookups and of the database updater, opt-in with `METRICS_ENABLED`.
//!
//! A lookup adds to three atomic counters, each a fixed slot of an array: no lock, no map and no
//! allocation. Every label value is known in advance, so the number of series is fixed as well.
//! Each thread counts into a shard of its own, which a scrape adds up. What the loaded database
//! knows, such as its build time, is read when the metrics are scraped and costs a lookup
//! nothing.

use crate::database::Database;
use crate::engine::LookupType;
use crate::services::lookup::ErrorCode;
use std::fmt::{self, Write};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

/// The text format, version 0.0.4, which every Prometheus server and agent reads
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// The upper bounds of the buckets of `atlas_lookup_duration_seconds`: in nanoseconds, and in
/// seconds as they are written. A lookup of one address takes a few microseconds.
const DURATION_BUCKETS: [(u64, &str); 16] = [
    (1_000, "0.000001"),
    (2_500, "0.0000025"),
    (5_000, "0.000005"),
    (10_000, "0.00001"),
    (25_000, "0.000025"),
    (50_000, "0.00005"),
    (100_000, "0.0001"),
    (250_000, "0.00025"),
    (500_000, "0.0005"),
    (1_000_000, "0.001"),
    (2_500_000, "0.0025"),
    (5_000_000, "0.005"),
    (10_000_000, "0.01"),
    (25_000_000, "0.025"),
    (50_000_000, "0.05"),
    (100_000_000, "0.1"),
];

/// What a run of the database updater came to, the `outcome` of
/// `atlas_database_update_runs_total`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// The database is current, or a newer one was installed
    Ok,
    /// The source may not be asked yet, see `Source::min_fetch_interval_secs`
    HeldBack,
    Failed,
}

impl UpdateOutcome {
    /// Every outcome, in the order of declaration: `ALL[outcome as usize] == outcome`
    pub const ALL: [Self; 3] = [Self::Ok, Self::HeldBack, Self::Failed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::HeldBack => "held_back",
            Self::Failed => "failed",
        }
    }
}

/// The most shards there are, however many CPUs there are
const MAX_SHARDS: usize = 64;

/// The next thread that records a lookup gets this index, which picks its shard
static NEXT_THREAD_INDEX: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static THREAD_INDEX: usize = NEXT_THREAD_INDEX.fetch_add(1, Relaxed);
}

/// The counters of an instance, shared by every worker. Only created if metrics are enabled.
#[derive(Debug)]
pub struct Metrics {
    /// The counters of the lookups, one shard per thread up to one per CPU, rounded up to a
    /// power of two. With one set for all, ten workers that count back to back made each
    /// other wait for the cache lines of the counters: a lookup took 20 times as long to count.
    shards: Box<[Shard]>,
    /// Written once per run of the updater, so one set does
    update_runs: [AtomicU64; UpdateOutcome::ALL.len()],
}

/// The counters of the lookups of one thread, or of a few once there are more threads than
/// shards. Aligned to 128 bytes, a cache line of Apple's CPUs and the pair of lines that x86
/// CPUs fetch together, so two shards never share a line.
#[derive(Debug, Default)]
#[repr(align(128))]
struct Shard {
    /// The durations of the lookups answered with `200`, per lookup type. Their count is the
    /// number of those lookups, so there is no counter of its own for it.
    lookup_durations: [Histogram; LookupType::ALL.len()],
    /// The addresses of the lookups answered with `200`, per lookup type, duplicates included
    lookup_addresses: [AtomicU64; LookupType::ALL.len()],
    /// The lookups answered with `400`, per error code
    lookup_errors: [AtomicU64; ErrorCode::ALL.len()],
}

impl Default for Metrics {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);

        Self::with_shards(cpus.next_power_of_two().min(MAX_SHARDS))
    }
}

impl Metrics {
    /// `count` is a power of two
    fn with_shards(count: usize) -> Self {
        assert!(count.is_power_of_two(), "{count} shards");

        Self {
            shards: (0..count).map(|_| Shard::default()).collect(),
            update_runs: Default::default(),
        }
    }

    /// The shard of the current thread
    #[inline]
    fn shard(&self) -> &Shard {
        let index = THREAD_INDEX.with(|index| *index);

        &self.shards[index & (self.shards.len() - 1)]
    }

    /// Counts a lookup answered with `200`. `duration` is the time from the start of the
    /// handler until the body was written.
    #[inline]
    pub fn record_lookup(&self, lookup_type: LookupType, addresses: usize, duration: Duration) {
        let shard = self.shard();
        let index = lookup_type as usize;

        shard.lookup_durations[index].observe(duration);
        shard.lookup_addresses[index].fetch_add(addresses as u64, Relaxed);
    }

    /// Counts a lookup answered with `400`
    #[inline]
    pub fn record_lookup_error(&self, code: ErrorCode) {
        self.shard().lookup_errors[code as usize].fetch_add(1, Relaxed);
    }

    pub fn record_update_run(&self, outcome: UpdateOutcome) {
        self.update_runs[outcome as usize].fetch_add(1, Relaxed);
    }

    /// A counter of every shard, added up
    fn total(&self, counter: impl Fn(&Shard) -> &AtomicU64) -> u64 {
        self.shards.iter().fold(0, |total, shard| {
            total.wrapping_add(counter(shard).load(Relaxed))
        })
    }

    fn durations(&self, lookup_type: LookupType) -> HistogramSnapshot {
        HistogramSnapshot::of(
            self.shards
                .iter()
                .map(|shard| &shard.lookup_durations[lookup_type as usize]),
        )
    }

    /// The metrics in the text format of Prometheus, with those of the database that
    /// `database` serves now
    pub fn render(&self, database: &Database) -> String {
        let loaded = database.current();
        let durations = LookupType::ALL.map(|lookup_type| self.durations(lookup_type));
        let mut out = String::with_capacity(16 * 1024);

        family(
            &mut out,
            "atlas_build_info",
            "gauge",
            "The version of Atlas, always 1",
        );
        sample(
            &mut out,
            "atlas_build_info",
            &[("version", env!("CARGO_PKG_VERSION"))],
            1,
        );

        family(
            &mut out,
            "atlas_database_info",
            "gauge",
            "The database that is served, always 1: its provider (DB_PROVIDER), the host:port \
             of DB_DOWNLOAD_URL for the url provider, its name and its file format",
        );
        sample(
            &mut out,
            "atlas_database_info",
            &[
                ("provider", database.provider()),
                ("server", database.server().unwrap_or_default()),
                ("name", database.name()),
                ("format", loaded.engine.format()),
            ],
            1,
        );

        family(
            &mut out,
            "atlas_database_build_timestamp_seconds",
            "gauge",
            "When the database that is served was built, as a Unix time",
        );
        sample(
            &mut out,
            "atlas_database_build_timestamp_seconds",
            &[],
            loaded.build_epoch(),
        );

        family(
            &mut out,
            "atlas_database_update_runs_total",
            "counter",
            "Runs of the database updater by outcome: ok (the database is current or was \
             updated), held_back (the source may not be asked yet) or failed",
        );
        for outcome in UpdateOutcome::ALL {
            sample(
                &mut out,
                "atlas_database_update_runs_total",
                &[("outcome", outcome.as_str())],
                self.update_runs[outcome as usize].load(Relaxed),
            );
        }

        family(
            &mut out,
            "atlas_lookup_requests_total",
            "counter",
            "Lookups answered with 200, by lookup type",
        );
        for lookup_type in LookupType::ALL {
            sample(
                &mut out,
                "atlas_lookup_requests_total",
                &[("lookup_type", lookup_type.as_str())],
                durations[lookup_type as usize].count,
            );
        }

        family(
            &mut out,
            "atlas_lookup_addresses_total",
            "counter",
            "Addresses in lookups answered with 200, by lookup type. An address that a request \
             repeats counts each time.",
        );
        for lookup_type in LookupType::ALL {
            sample(
                &mut out,
                "atlas_lookup_addresses_total",
                &[("lookup_type", lookup_type.as_str())],
                self.total(|shard| &shard.lookup_addresses[lookup_type as usize]),
            );
        }

        family(
            &mut out,
            "atlas_lookup_errors_total",
            "counter",
            "Lookups answered with 400, by error code",
        );
        for code in ErrorCode::ALL {
            sample(
                &mut out,
                "atlas_lookup_errors_total",
                &[("code", code.as_str())],
                self.total(|shard| &shard.lookup_errors[code as usize]),
            );
        }

        family(
            &mut out,
            "atlas_lookup_duration_seconds",
            "histogram",
            "Time from the start of a lookup answered with 200 until its body is written, by \
             lookup type. The HTTP stack is not part of it.",
        );
        for lookup_type in LookupType::ALL {
            durations[lookup_type as usize].write(
                &mut out,
                "atlas_lookup_duration_seconds",
                ("lookup_type", lookup_type.as_str()),
            );
        }

        out
    }
}

#[derive(Debug, Default)]
struct Histogram {
    /// Observations per bucket, not cumulative, with the one above every bound (`+Inf`) last
    buckets: [AtomicU64; DURATION_BUCKETS.len() + 1],
    sum_nanos: AtomicU64,
}

impl Histogram {
    #[inline]
    fn observe(&self, duration: Duration) {
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        let bucket = DURATION_BUCKETS
            .iter()
            .position(|&(bound, _)| nanos <= bound)
            .unwrap_or(DURATION_BUCKETS.len());

        self.buckets[bucket].fetch_add(1, Relaxed);
        self.sum_nanos.fetch_add(nanos, Relaxed);
    }
}

struct HistogramSnapshot {
    buckets: [u64; DURATION_BUCKETS.len() + 1],
    count: u64,
    sum_nanos: u64,
}

impl HistogramSnapshot {
    /// `histograms` added up. The count is the sum of the buckets that are read, so the
    /// cumulative buckets never exceed it, even while lookups are counted.
    fn of<'a>(histograms: impl IntoIterator<Item = &'a Histogram>) -> Self {
        let mut buckets = [0_u64; DURATION_BUCKETS.len() + 1];
        let mut sum_nanos = 0_u64;

        for histogram in histograms {
            for (total, bucket) in buckets.iter_mut().zip(&histogram.buckets) {
                *total = total.wrapping_add(bucket.load(Relaxed));
            }

            sum_nanos = sum_nanos.wrapping_add(histogram.sum_nanos.load(Relaxed));
        }

        Self {
            buckets,
            count: buckets
                .iter()
                .fold(0, |count, &bucket| count.wrapping_add(bucket)),
            sum_nanos,
        }
    }

    fn write(&self, out: &mut String, name: &str, label: (&str, &str)) {
        let bucket_name = format!("{name}_bucket");
        let mut cumulative = 0;

        for (index, &(_, bound)) in DURATION_BUCKETS.iter().enumerate() {
            cumulative += self.buckets[index];
            sample(out, &bucket_name, &[label, ("le", bound)], cumulative);
        }

        sample(out, &bucket_name, &[label, ("le", "+Inf")], self.count);
        sample(
            out,
            &format!("{name}_sum"),
            &[label],
            self.sum_nanos as f64 / 1e9,
        );
        sample(out, &format!("{name}_count"), &[label], self.count);
    }
}

/// Writes the `# HELP` and the `# TYPE` line of a metric. `help` holds no `\` and no line break.
fn family(out: &mut String, name: &str, kind: &str, help: &str) {
    writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}")
        .expect("writing to a String cannot fail");
}

/// Writes one sample. Label values are escaped, the names are constants.
fn sample(out: &mut String, name: &str, labels: &[(&str, &str)], value: impl fmt::Display) {
    out.push_str(name);

    if !labels.is_empty() {
        out.push('{');

        for (index, (label, value)) in labels.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }

            out.push_str(label);
            out.push_str("=\"");
            write_label_value(out, value);
            out.push('"');
        }

        out.push('}');
    }

    writeln!(out, " {value}").expect("writing to a String cannot fail");
}

fn write_label_value(out: &mut String, value: &str) {
    for char in value.chars() {
        match char {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            char => out.push(char),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DURATION_BUCKETS, Histogram, HistogramSnapshot, MAX_SHARDS, Metrics, UpdateOutcome, sample,
    };
    use crate::engine::LookupType;
    use crate::services::lookup::ErrorCode;
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::Duration;

    fn bucket_of(nanos: u64) -> usize {
        let histogram = Histogram::default();
        histogram.observe(Duration::from_nanos(nanos));

        let snapshot = HistogramSnapshot::of([&histogram]);
        assert_eq!(snapshot.count, 1);
        assert_eq!(snapshot.sum_nanos, nanos);

        snapshot
            .buckets
            .iter()
            .position(|&count| count == 1)
            .unwrap()
    }

    #[test]
    fn test_observation_goes_into_the_first_bucket_it_is_not_above() {
        assert_eq!(bucket_of(0), 0);

        for (index, &(bound, written)) in DURATION_BUCKETS.iter().enumerate() {
            assert_eq!(bucket_of(bound - 1), index, "{written}");
            assert_eq!(bucket_of(bound), index, "{written}");
            assert_eq!(bucket_of(bound + 1), index + 1, "{written}");
            assert_eq!(written.parse::<f64>().unwrap(), bound as f64 / 1e9);
        }

        assert_eq!(bucket_of(u64::MAX), DURATION_BUCKETS.len());
        assert!(DURATION_BUCKETS.is_sorted_by_key(|&(bound, _)| bound));
    }

    #[test]
    fn test_histogram_is_written_cumulative() {
        let histogram = Histogram::default();

        for micros in [1, 7, 7, 30, 200_000] {
            histogram.observe(Duration::from_micros(micros));
        }

        let mut out = String::new();
        HistogramSnapshot::of([&histogram]).write(&mut out, "h", ("lookup_type", "raw"));
        let lines: Vec<&str> = out.lines().collect();

        assert_eq!(lines[0], r#"h_bucket{lookup_type="raw",le="0.000001"} 1"#);
        assert_eq!(lines[1], r#"h_bucket{lookup_type="raw",le="0.0000025"} 1"#);
        assert_eq!(lines[2], r#"h_bucket{lookup_type="raw",le="0.000005"} 1"#);
        assert_eq!(lines[3], r#"h_bucket{lookup_type="raw",le="0.00001"} 3"#);
        assert_eq!(lines[4], r#"h_bucket{lookup_type="raw",le="0.000025"} 3"#);
        assert_eq!(lines[5], r#"h_bucket{lookup_type="raw",le="0.00005"} 4"#);
        assert_eq!(lines[15], r#"h_bucket{lookup_type="raw",le="0.1"} 4"#);
        assert_eq!(lines[16], r#"h_bucket{lookup_type="raw",le="+Inf"} 5"#);
        assert_eq!(lines[17], r#"h_sum{lookup_type="raw"} 0.200045"#);
        assert_eq!(lines[18], r#"h_count{lookup_type="raw"} 5"#);
        assert_eq!(lines.len(), 19);
    }

    #[test]
    fn test_label_values_are_escaped() {
        let mut out = String::new();
        sample(&mut out, "m", &[("a", "x\\y\"z\nw"), ("b", "ü")], 2);

        assert_eq!(out, "m{a=\"x\\\\y\\\"z\\nw\",b=\"ü\"} 2\n");

        out.clear();
        sample(&mut out, "m", &[], 0.5);

        assert_eq!(out, "m 0.5\n");
    }

    /// More threads than shards, so threads share shards as well
    #[test]
    fn test_lookups_of_every_thread_are_added_up() {
        const THREADS: usize = 6;
        const LOOKUPS: u64 = 1000;

        let metrics = Metrics::with_shards(4);

        std::thread::scope(|scope| {
            for thread in 0..THREADS {
                let metrics = &metrics;

                scope.spawn(move || {
                    for _ in 0..LOOKUPS {
                        metrics.record_lookup(LookupType::Raw, 3, Duration::from_micros(7));
                        metrics.record_lookup(LookupType::City, 1, Duration::from_secs(1));
                        metrics.record_lookup_error(ErrorCode::ALL[thread % 3]);
                    }
                });
            }
        });

        let threads = THREADS as u64;
        let raw = metrics.durations(LookupType::Raw);
        let city = metrics.durations(LookupType::City);

        assert_eq!(raw.count, threads * LOOKUPS);
        assert_eq!(raw.buckets[3], threads * LOOKUPS);
        assert_eq!(raw.sum_nanos, threads * LOOKUPS * 7_000);
        assert_eq!(city.count, threads * LOOKUPS);
        assert_eq!(city.buckets[DURATION_BUCKETS.len()], threads * LOOKUPS);
        assert_eq!(metrics.durations(LookupType::Asn).count, 0);

        let addresses = |lookup_type: LookupType| {
            metrics.total(|shard| &shard.lookup_addresses[lookup_type as usize])
        };
        assert_eq!(addresses(LookupType::Raw), 3 * threads * LOOKUPS);
        assert_eq!(addresses(LookupType::City), threads * LOOKUPS);

        for code in ErrorCode::ALL {
            let errors = metrics.total(|shard| &shard.lookup_errors[code as usize]);
            assert_eq!(errors, 2 * LOOKUPS, "{code:?}");
        }

        // Only this test of the library records lookups, so the threads got indices in a row
        let used = metrics
            .shards
            .iter()
            .filter(|shard| shard.lookup_addresses[LookupType::City as usize].load(Relaxed) > 0)
            .count();
        assert!(used > 1, "{used}");
    }

    #[test]
    fn test_shards_are_a_power_of_two_and_do_not_share_cache_lines() {
        let shards = Metrics::default().shards;

        assert!(shards.len().is_power_of_two());
        assert!((1..=MAX_SHARDS).contains(&shards.len()));
        assert_eq!(std::mem::align_of_val(&shards[0]), 128);
        assert_eq!(size_of_val(&shards[0]) % 128, 0);
    }

    /// Counters are indexed by `as usize`, so every value has to be in `ALL` at its index
    #[test]
    fn test_all_is_in_the_order_of_declaration() {
        for (index, outcome) in UpdateOutcome::ALL.into_iter().enumerate() {
            assert_eq!(outcome as usize, index, "{outcome:?}");
        }

        for (index, code) in ErrorCode::ALL.into_iter().enumerate() {
            assert_eq!(code as usize, index, "{code:?}");
        }
    }
}
