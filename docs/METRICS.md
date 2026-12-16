# Metrics

Atlas can serve metrics in the Prometheus text format: lookups by lookup type, `raw` included, how
long they take, the lookups answered with an error, the database that is served and how its updates
go. They are off by default: then nothing is counted and no port is opened.

Metrics are not in a release yet: until a release includes them, use the `main` image tag, see
[Choosing an image version](../README.md#choosing-an-image-version).

## Enabling them

| Variable | Default | Description |
|---|---|---|
| `METRICS_ENABLED` | `false` | `true` serves the metrics at `/metrics` on `METRICS_PORT`. |
| `METRICS_PORT` | `9090` | Port of the metrics, on the address of `HOST`. Must differ from `PORT`. Only read with `METRICS_ENABLED=true`. |

The metrics have a server of their own, with one worker, so a scrape never waits for the workers
that answer lookups. They are not served on `PORT`: there `/metrics` answers `404`. At start, Atlas
prints the address:

```
Serving metrics on 0.0.0.0:9090/metrics
```

In a container, publish `METRICS_PORT` like `PORT`, for example `-p 9090:9090` with Docker.

The endpoint has no authentication, like the API. It shows the name of the database, the host and
the port of `DB_DOWNLOAD_URL` and how many lookups of each type are made, so keep `METRICS_PORT`
reachable for your Prometheus only.

## Scraping them

`/metrics` is the path Prometheus scrapes by default, so a target is enough:

```yaml
scrape_configs:
  - job_name: atlas
    static_configs:
      - targets: ["atlas:9090"]
```

A scrape answers about 23 KB of text.

## The metrics

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `atlas_lookup_requests_total` | counter | `lookup_type` | Lookups answered with `200` |
| `atlas_lookup_addresses_total` | counter | `lookup_type` | Addresses in those lookups. An address that a request repeats counts each time. |
| `atlas_lookup_duration_seconds` | histogram | `lookup_type` | Time from the start of a lookup until its body is written |
| `atlas_lookup_errors_total` | counter | `code` | Lookups answered with `400` |
| `atlas_database_info` | gauge | `provider`, `server`, `name`, `format` | Always `1`, the database that is served |
| `atlas_database_build_timestamp_seconds` | gauge | | When the database that is served was built, as a Unix time |
| `atlas_database_update_in_progress` | gauge | | `1` while a run of the updater is in progress, otherwise `0` |
| `atlas_database_update_started_timestamp_seconds` | gauge | | When the latest run of the updater started, as a Unix time |
| `atlas_database_update_runs_total` | counter | `outcome` | Runs of the updater that ended |
| `atlas_database_update_duration_seconds` | histogram | `outcome` | Time from the start of a run of the updater until it ended |
| `atlas_build_info` | gauge | `version` | Always `1`, the version of Atlas |

### Lookups

`lookup_type` is one of the values of `lookup_type` in [API](../README.md#api): `anonymous_ip`,
`asn`, `city`, `connection_type`, `country`, `density_income`, `enterprise`, `ip2location`,
`ip2proxy`, `isp` and `raw`. So the lookups of each type, `raw` included, are series of their own,
see [Queries](#queries) for the share of raw lookups.

`atlas_lookup_requests_total` and `atlas_lookup_addresses_total` together give the average
number of addresses per request: a request may ask for several addresses, separated by commas.

`atlas_lookup_duration_seconds` starts when the lookup handler is called and stops when the body of
its response is written. It holds parsing the addresses, looking them up and writing the JSON. The
HTTP stack is not part of it: reading the request, routing it and sending the response. Its buckets
are 1, 2.5, 5, 10, 25, 50, 100, 250 and 500 µs and 1, 2.5, 5, 10, 25, 50 and 100 ms. A lookup of
one address usually takes a few microseconds, so the buckets start that low.

### Errors

`code` is the error code of the response: `INVALID_IP`, `TOO_MANY_IPS` or `INVALID_LOOKUP_TYPE`,
see [API](../README.md#api). A lookup answered with `400` is only counted in
`atlas_lookup_errors_total`, without its lookup type: the other lookup metrics only count lookups
answered with `200`.

### The database

`atlas_database_info` has the database in its labels:

- `provider`: the `DB_PROVIDER`, `maxmind`, `ip2location` or `url`
- `server`: for `DB_PROVIDER=url`, the host and the port of `DB_DOWNLOAD_URL` as `host:port`, like
  the `instance` label of Prometheus: `download.example.com:443`, or `[::1]:8443` for an IPv6
  address. The port is given even where the URL leaves it out, `443` for `https` and `80` for
  `http`. Nothing else of the URL is in it, since the rest may hold a token, and a server that a
  download is redirected to does not change it. Empty for `maxmind` and `ip2location`, which
  Prometheus stores as no label.
- `name`: the name of the database, `MAXMIND_DB_VARIANT`, `IP2LOCATION_DB_CODE` or `DB_NAME`
- `format`: its file format, `mmdb` or `bin`

`atlas_database_build_timestamp_seconds` is the build time that the database file holds. It changes
when an update installs a newer database, so it also shows when updates happen.

Both are read from the database when Prometheus scrapes, so they cost lookups nothing.

### Updates

`outcome` says how a run of the updater ended:

- `ok`: the database is current, or a newer one was installed. Atlas does not tell the two apart
  here: an installed update shows in `atlas_database_build_timestamp_seconds`.
- `held_back`: the provider may not be asked yet, so nothing was sent. Atlas limits how often it
  asks IP2Location, and a server of `DB_PROVIDER=url` that does not support conditional requests,
  see [Configuration](../README.md#configuration). The check is made when that time is over.
- `failed`: the check or the download failed. Atlas prints the reason and tries again 5 minutes
  later.

The first run is at start, right after the database is loaded. Loading or downloading the database
before Atlas starts serving is not a run.

A run that downloads a database can take minutes, so it shows before it ends:
`atlas_database_update_in_progress` is `1` from its start until it ends, and
`atlas_database_update_started_timestamp_seconds` holds the time it started, with milliseconds. It
keeps that time after the run, until the next one starts, so a run that starts and ends between two
scrapes still shows in it. It is `0` before the first run. While a run is in progress,
`time() - atlas_database_update_started_timestamp_seconds` is how long it has taken so far.

A run is counted in `atlas_database_update_runs_total` and `atlas_database_update_duration_seconds`
once it ends, with its outcome. Its duration holds the check, the download, unpacking, verifying and
loading the new database, the swap and removing the old version. A run that does not ask the
provider ends in the first bucket: in the example below it took 0.7 ms. The buckets are 10, 25, 50,
100, 250 and 500 ms and 1, 2.5, 5, 10, 25, 50, 100, 250, 500 and 1000 s. A download may take up to
an hour: a run longer than 1000 s is only in `+Inf`.

Lookups do not wait for a run. The database that is served is swapped for the new one at once,
and lookups in progress end on the database they started on.

### Series

Label values only come from the fixed lists above and from the configuration, and an address is
never a label. So there are always 299 series, all there from the start, the counters at `0`: 11
for the version, the database, the updates and the errors, 19 for the durations of each of the 3
outcomes, and 21 for each of the 11 lookup types. The counters start at `0` again when Atlas
restarts, which `rate` and `increase` allow for.

## Example

An excerpt of a scrape after a lookup of two addresses with `city`, a lookup of one address with
`raw`, and a lookup of the address `nope`:

```
# HELP atlas_build_info The version of Atlas, always 1
# TYPE atlas_build_info gauge
atlas_build_info{version="0.1.0"} 1
# HELP atlas_database_info The database that is served, always 1: its provider (DB_PROVIDER), the host:port of DB_DOWNLOAD_URL for the url provider, its name and its file format
# TYPE atlas_database_info gauge
atlas_database_info{provider="maxmind",server="",name="GeoIP2-City-Test",format="mmdb"} 1
# HELP atlas_database_build_timestamp_seconds When the database that is served was built, as a Unix time
# TYPE atlas_database_build_timestamp_seconds gauge
atlas_database_build_timestamp_seconds 1704728164
# HELP atlas_database_update_in_progress 1 while a run of the database updater is in progress, otherwise 0
# TYPE atlas_database_update_in_progress gauge
atlas_database_update_in_progress 0
# HELP atlas_database_update_started_timestamp_seconds When the latest run of the database updater started, as a Unix time. 0 before the first run.
# TYPE atlas_database_update_started_timestamp_seconds gauge
atlas_database_update_started_timestamp_seconds 1797441045.799
# HELP atlas_database_update_runs_total Runs of the database updater by outcome: ok (the database is current or was updated), held_back (the source may not be asked yet) or failed
# TYPE atlas_database_update_runs_total counter
atlas_database_update_runs_total{outcome="ok"} 0
atlas_database_update_runs_total{outcome="held_back"} 0
atlas_database_update_runs_total{outcome="failed"} 1
# HELP atlas_database_update_duration_seconds Time from the start of a run of the database updater until it ended, by outcome. Lookups do not wait for it.
# TYPE atlas_database_update_duration_seconds histogram
...
atlas_database_update_duration_seconds_bucket{outcome="failed",le="0.01"} 1
...
atlas_database_update_duration_seconds_bucket{outcome="failed",le="+Inf"} 1
atlas_database_update_duration_seconds_sum{outcome="failed"} 0.00068775
atlas_database_update_duration_seconds_count{outcome="failed"} 1
# HELP atlas_lookup_requests_total Lookups answered with 200, by lookup type
# TYPE atlas_lookup_requests_total counter
atlas_lookup_requests_total{lookup_type="anonymous_ip"} 0
atlas_lookup_requests_total{lookup_type="asn"} 0
atlas_lookup_requests_total{lookup_type="city"} 1
...
atlas_lookup_requests_total{lookup_type="raw"} 1
# HELP atlas_lookup_addresses_total Addresses in lookups answered with 200, by lookup type. An address that a request repeats counts each time.
# TYPE atlas_lookup_addresses_total counter
...
atlas_lookup_addresses_total{lookup_type="city"} 2
...
# HELP atlas_lookup_errors_total Lookups answered with 400, by error code
# TYPE atlas_lookup_errors_total counter
atlas_lookup_errors_total{code="INVALID_IP"} 1
atlas_lookup_errors_total{code="TOO_MANY_IPS"} 0
atlas_lookup_errors_total{code="INVALID_LOOKUP_TYPE"} 0
# HELP atlas_lookup_duration_seconds Time from the start of a lookup answered with 200 until its body is written, by lookup type. The HTTP stack is not part of it.
# TYPE atlas_lookup_duration_seconds histogram
...
atlas_lookup_duration_seconds_bucket{lookup_type="city",le="0.0001"} 0
atlas_lookup_duration_seconds_bucket{lookup_type="city",le="0.00025"} 1
...
atlas_lookup_duration_seconds_bucket{lookup_type="city",le="+Inf"} 1
atlas_lookup_duration_seconds_sum{lookup_type="city"} 0.000127083
atlas_lookup_duration_seconds_count{lookup_type="city"} 1
...
```

The failed update run is the one at start: this instance had no MaxMind credentials, so it ended
before it asked MaxMind.

## Queries

```promql
# Lookups per second, by lookup type
sum by (lookup_type) (rate(atlas_lookup_requests_total[5m]))

# Share of the lookups that are raw lookups
sum(rate(atlas_lookup_requests_total{lookup_type="raw"}[5m])) / sum(rate(atlas_lookup_requests_total[5m]))

# Addresses per request, by lookup type
sum by (lookup_type) (rate(atlas_lookup_addresses_total[5m]))
  / sum by (lookup_type) (rate(atlas_lookup_requests_total[5m]))

# 99th percentile of the lookup time, by lookup type
histogram_quantile(0.99, sum by (lookup_type, le) (rate(atlas_lookup_duration_seconds_bucket[5m])))

# Errors per second, by code
sum by (code) (rate(atlas_lookup_errors_total[5m]))

# Age of the database in days, to alert on a database that stopped being updated
(time() - atlas_database_build_timestamp_seconds) / 86400

# Failed update runs in the last day
increase(atlas_database_update_runs_total{outcome="failed"}[1d])

# An update run that has been in progress for more than 30 minutes
atlas_database_update_in_progress == 1
  and (time() - atlas_database_update_started_timestamp_seconds) > 1800

# Average time of an update run in the last day, by outcome
sum by (outcome) (increase(atlas_database_update_duration_seconds_sum[1d]))
  / sum by (outcome) (increase(atlas_database_update_duration_seconds_count[1d]))
```

## Cost

With metrics off, a lookup only checks that there are none. With metrics on, a lookup reads the
clock twice and adds to three counters, without locks or allocations. Each worker thread has a set
of counters of its own, so threads never wait for each other, and a scrape adds the sets together.
A `400` adds to one counter.

On an Apple M1 Max (10 cores), counting took about 48 ns per lookup on one thread, and 58 ns with
10 threads counting at once. 41 ns of that are the two reads of the clock, which are slow on macOS.
For scale, a lookup of one address with `raw` took 3.1 µs. In an HTTP load test, about 128,000
requests per second of one address each, the throughput with metrics on, with metrics off and of a
build without metrics differed by less than 1%.

The rest of the work is done when Prometheus scrapes the endpoint, on the thread of the metrics
server.
