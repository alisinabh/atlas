# Atlas

<img height="160" align="right" src="https://github.com/alisinabh/atlas/raw/main/assets/atlas-logo.png" alt="Atlas">

[![Atlas CI](https://github.com/alisinabh/atlas-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/alisinabh/atlas-rs)
[![Docker image version](https://img.shields.io/docker/v/alisinabh/atlas?sort=semver&label=docker)](https://hub.docker.com/r/alisinabh/atlas)
[![Docker image size](https://img.shields.io/docker/image-size/alisinabh/atlas?sort=semver)](https://hub.docker.com/r/alisinabh/atlas)
[![Docker pulls](https://img.shields.io/docker/pulls/alisinabh/atlas)](https://hub.docker.com/r/alisinabh/atlas)

Atlas is a GeoIP HTTP service built in Rust. It downloads a [MaxMind](https://www.maxmind.com) database,
an [IP2Location](https://www.ip2location.com) package or a database file from a URL you give, chosen
with `DB_PROVIDER`, keeps it up to date and answers IP geolocation lookups over a very simple HTTP API,
so your services get current IP data without handling database files themselves.

Learn more about Atlas in [**my blog post here**](https://hackernoon.com/ip-geo-location-local-database-vs-remote-apifinding-the-middle-ground-with-atlas).

| | |
|---|---|
| Docker image | [`alisinabh/atlas`](https://hub.docker.com/r/alisinabh/atlas) |
| Source | https://github.com/alisinabh/atlas |
| Live demo and API docs | https://atlas-rs.fly.dev/swagger-ui/ |

This is not MongoDB Atlas or Ariga's Atlas schema tool.

This README describes the `main` branch. For a released version, read the README at its tag,
for example https://github.com/alisinabh/atlas/blob/v0.1.0/README.md.

## Features

- Automatic database updates: downloads MaxMind's GeoIP databases, IP2Location's packages or a database
  file from any URL and keeps them current.
- Dead-simple HTTP API: one lookup endpoint, up to 50 addresses per request.
- Low memory footprint: a single small binary; the database is the only sizeable thing it holds in memory.
- Configurable: choose the provider, then the MaxMind edition (GeoLite2, GeoIP2, Enterprise, ISP, ...),
  the IP2Location package or the URL of the database to serve.
- Opt-in Prometheus metrics on a port of their own, see [Metrics](#metrics).

## Quick start

You need a MaxMind account ID and license key. GeoLite2 databases are free:
https://dev.maxmind.com/geoip/geolite2-free-geolocation-data

```
docker run --rm \
  -e MAXMIND_ACCOUNT_ID={account id here} \
  -e MAXMIND_LICENSE_KEY={license key here} \
  -p 8080:8080 \
  alisinabh/atlas:v0.1.0
```

Replace `v0.1.0` with the newest release, see [Choosing an image version](#choosing-an-image-version).
Then look up an address:

```
curl http://localhost:8080/geoip/lookup/city/8.8.8.8
```

## Providers

An instance serves one database from one provider, chosen with `DB_PROVIDER`. MaxMind is the
default, and the quick start above uses it.

| Provider | `DB_PROVIDER` | What you need | Variables | Lookup types |
|---|---|---|---|---|
| [MaxMind](https://www.maxmind.com) | `maxmind` (the default) | A MaxMind account. GeoLite2 databases are free. | `MAXMIND_ACCOUNT_ID`, `MAXMIND_LICENSE_KEY`, `MAXMIND_DB_VARIANT` | The one that matches the edition, see [API](#api), and `raw` |
| [IP2Location](https://www.ip2location.com) | `ip2location` | An IP2Location account and its download token. [LITE](https://lite.ip2location.com) packages are free. | `IP2LOCATION_TOKEN`, `IP2LOCATION_DB_CODE` | MMDB packages: `city` and `country` for `DB11LITEMMDB`, `country` for `DB1LITEMMDB`, `asn` for `DBASNLITEMMDB`. BIN packages: `ip2location` for IP2Location packages such as `DB11LITEBIN`, `ip2proxy` for IP2Proxy packages such as `PX11LITEBIN`. `raw` for any package. |
| Any URL | `url` | The URL of a database file in MMDB or in IP2Location BIN format, or of an archive of one, see [A database from a URL](#a-database-from-a-url). | `DB_DOWNLOAD_URL`, `DB_NAME` | The ones that match the file: the types of the table under [API](#api) for an MMDB file in MaxMind's record layout, `ip2location` or `ip2proxy` for a BIN file. `raw` for any file. |

Every variable is described under [Configuration](#configuration).

IP2Location support and the `url` provider are not in a release yet: until a release includes them,
use the `main` image tag, see [Choosing an image version](#choosing-an-image-version). Atlas was
run against IP2Location's service on 2026-12-14, with the download token of a free account:
`DB1LITEMMDB`, `DB11LITEMMDB` and `DBASNLITEMMDB` were downloaded, installed and looked up, and
each answered the lookup types that the table gives it. The download limit of the account was not
reached in that run, so what the service answers beyond the limit has not been seen. Atlas prints
the start of any text that the service sends in place of an archive. See
[Configuration](#configuration) for what the files hold.

The run also covered the BIN packages `DB11LITEBIN`, `DB11LITEBINIPV6`, `PX12LITEBIN` and
`DBASNLITEBIN`. On these four files, Atlas and IP2Location's official Go libraries gave the same
answer in 96,801,302 lookups: the first and the last address of every range, and random addresses.
So the package types DB11, DB26, which is the type of the ASN file, and PX12 have met real data,
and DB1 and PX1 had before. The fields of the other types rest on the tables of those libraries.

### A database from a URL

With `DB_PROVIDER=url`, Atlas downloads the file behind `DB_DOWNLOAD_URL` and installs it under the
name `DB_NAME`. The file can be:

- a database in MMDB format or in IP2Location's BIN format,
- a gzip file of one (not of another gzip file or of a ZIP archive),
- a tar, `.tar.gz` or ZIP archive that holds exactly one database file (`.mmdb` or `.bin`), next to
  any other files.

Atlas tells what a download is from its content, not from the URL or the headers of the response.

These two URLs were tested against DB-IP's server:

| Database | `DB_DOWNLOAD_URL` | Lookup types that answer |
|---|---|---|
| [DB-IP Lite](https://db-ip.com/db/lite.php) Country | `https://download.db-ip.com/free/dbip-country-lite-2026-12.mmdb.gz` | `country`, `raw` |
| [DB-IP Lite](https://db-ip.com/db/lite.php) City | `https://download.db-ip.com/free/dbip-city-lite-2026-12.mmdb.gz` | `city`, `country`, `raw` |

```
docker run --rm \
  -e DB_PROVIDER=url \
  -e DB_NAME=dbip-city \
  -e DB_DOWNLOAD_URL=https://download.db-ip.com/free/dbip-city-lite-2026-12.mmdb.gz \
  -p 8080:8080 \
  alisinabh/atlas:main
```

Both downloads needed no account. The month of the release (`2026-12`) is part of the URL, so such
a URL names one release and Atlas does not move on to the next one by itself: change
`DB_DOWNLOAD_URL` to get it. In the test, the server sent an `ETag` and a `Last-Modified` header and
answered the checks that followed with `304 Not Modified`. The URLs of other months, and whether
DB-IP changes the file behind the URL of a month, were not tested.

Not tested: IPinfo Lite, because its download needs an account token. Its records are flat and do
not have MaxMind's layout, so `raw` is the lookup type for it.

The download server is trusted to say where the file is: with a redirect it can make Atlas request
any other `https` host by name, also one that only Atlas can reach. Atlas does not follow a redirect
to an IP address of a private, loopback or link-local range, prints nothing of what another host
answered, passes nothing of any answer on to API clients, and keeps only a file that loads as a
database.

### Database licences

Whoever operates Atlas with a free database has to follow that database's licence.

The IP2Location LITE packages DB1, DB11 and ASN and the IP2Proxy LITE packages PX1 and PX10 are
released under Creative Commons Attribution-ShareAlike 4.0 (CC BY-SA 4.0). The other LITE packages
of the two products, for example DB3, DB5 and PX11, are under the IP2Location LITE License
Agreement. Both require attribution. IP2Location asks for this sentence for an IP2Location package,
with the name of your product in it:

> [Product Name] uses the IP2Location LITE database for [IP geolocation](https://www.ip2location.com).

For the ASN package:

> [Product Name] uses the IP2Location ASN LITE database for [autonomous system lookup](https://www.ip2location.com).

For an IP2Proxy package (a `PX...` code):

> [Product Name] uses the IP2Proxy LITE database for [proxy and VPN detection](https://www.ip2location.com).

Take the exact text from the `README_LITE.TXT` of the archive of your package, or from its page at
https://lite.ip2location.com, and see
[IP2Location's terms of use](https://lite.ip2location.com/terms-of-use).

For MaxMind's GeoLite2 databases, see the
[GeoLite2 page](https://dev.maxmind.com/geoip/geolite2-free-geolocation-data).
DB-IP Lite is licensed under Creative Commons Attribution 4.0 and requires attribution to DB-IP.com;
a web application must link back to DB-IP.com on the pages that show or use results from the
database. See the terms on the [DB-IP Lite page](https://db-ip.com/db/lite.php).

## API

### `GET /geoip/lookup/{lookup_type}/{ip_addresses}`

`ip_addresses` is one IPv4 or IPv6 address, or up to 50 of them separated by commas.

`lookup_type` selects the kind of record. An Atlas instance serves **one** database
(`MAXMIND_DB_VARIANT`, `IP2LOCATION_DB_CODE` with `DB_PROVIDER=ip2location`, or the file behind
`DB_DOWNLOAD_URL` with `DB_PROVIDER=url`), so the lookup type has to match it:

| `lookup_type` | Database | Free edition ID or package code |
|---|---|---|
| `city` | GeoLite2 City, GeoIP2 City | `GeoLite2-City` (the default) |
| `country` | GeoLite2 Country, GeoIP2 Country; also answered by City databases | `GeoLite2-Country` |
| `asn` | GeoLite2 ASN | `GeoLite2-ASN` |
| `isp` | GeoIP2 ISP | |
| `anonymous_ip` | GeoIP2 Anonymous IP | |
| `connection_type` | GeoIP2 Connection Type | |
| `density_income` | GeoIP2 DensityIncome | |
| `enterprise` | GeoIP2 Enterprise | |
| `ip2location` | IP2Location packages in BIN format, see [Configuration](#configuration) | `DB11LITEBIN` |
| `ip2proxy` | IP2Proxy packages in BIN format, see [Configuration](#configuration) | `PX11LITEBIN` |
| `raw` | Any database, whatever its record layout | |

Paid GeoIP2 editions use the edition ID shown in your MaxMind account. To serve two databases,
for example City and ASN, run two instances. For the lookup types of an IP2Location package, see
[Providers](#providers).

`raw` returns the record as it is stored in the database, whatever its fields are. It is meant for
databases that do not have the record layout of MaxMind's GeoIP2 databases. Byte strings come as
arrays of numbers, and integers are written in full, up to 128 bits, so a client that reads every
number as a 64-bit float loses digits of the large ones. On a GeoIP2 database, `raw` returns what the
matching lookup type returns, plus stored fields that the typed result does not know, such as
`traits.is_anonymous_proxy`. On an IP2Location BIN package, it returns what `ip2location` or
`ip2proxy` returns.

A response maps every requested address to its record, in the order of the request. This one is
from `/geoip/lookup/city/8.8.8.8,10.0.0.1`, with the translated `names` cut down to English:

```json
{
  "results": {
    "8.8.8.8": {
      "continent": { "code": "NA", "geoname_id": 6255149, "names": { "en": "North America" } },
      "country": { "geoname_id": 6252001, "iso_code": "US", "names": { "en": "United States" } },
      "location": { "accuracy_radius": 1000, "latitude": 37.751, "longitude": -97.822, "time_zone": "America/Chicago" },
      "registered_country": { "geoname_id": 6252001, "iso_code": "US", "names": { "en": "United States" } }
    },
    "10.0.0.1": null
  },
  "database_build_epoch": 1796752516
}
```

A result is `null`, with status `200`, when:

- the address is not in the database,
- the database has no data for the lookup type (an `asn` lookup on a City database),
- the record would be longer than 64 KiB as JSON, whatever the lookup type,
- the address is private, loopback, link-local, multicast or otherwise not publicly routable.

So a response full of `null`s usually means the lookup type does not match the database.

Errors are status `400` with `{"error": {"message": "...", "code": "..."}}`:

| `code` | Cause |
|---|---|
| `INVALID_IP` | An entry is not an IP address. This includes an empty entry, such as a trailing comma. |
| `TOO_MANY_IPS` | More than 50 addresses. |
| `INVALID_LOOKUP_TYPE` | `lookup_type` is not one of the values above. |

Lookup responses carry `Cache-Control: public, max-age=3600`, see `LOOKUP_CACHE_MAX_AGE_SECONDS`.

### `GET /health`

Returns `200` with the body `Ok` once the service is up. Use it for readiness and liveness checks.

### OpenAPI

Atlas generates an OpenAPI 3.1 specification. With `SWAGGER_UI_ENABLED=true` an instance serves it at
`/api-docs/openapi.json` and a Swagger UI at `/swagger-ui/`. The `main` branch is hosted at
https://atlas-rs.fly.dev/api-docs/openapi.json and https://atlas-rs.fly.dev/swagger-ui/.

## Metrics

With `METRICS_ENABLED=true`, Atlas serves metrics in the Prometheus text format at `/metrics` on
`METRICS_PORT` (`9090`), and not on `PORT`. They are off by default: then nothing is counted and no
port is opened. Metrics are not in a release yet: until a release includes them, use the `main`
image tag, see [Choosing an image version](#choosing-an-image-version).

The endpoint has no authentication, like the API. It shows the name of the database and how many
lookups of each type are made, so keep `METRICS_PORT` reachable for your Prometheus only.

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `atlas_lookup_requests_total` | counter | `lookup_type` | Lookups answered with `200` |
| `atlas_lookup_addresses_total` | counter | `lookup_type` | Addresses in those lookups. An address that a request repeats counts each time. |
| `atlas_lookup_duration_seconds` | histogram | `lookup_type` | Time from the start of a lookup until its body is written, without the HTTP stack. Buckets from 1 µs to 100 ms. |
| `atlas_lookup_errors_total` | counter | `code` | Lookups answered with `400`: `INVALID_IP`, `TOO_MANY_IPS` or `INVALID_LOOKUP_TYPE` |
| `atlas_database_info` | gauge | `provider`, `name`, `format` | Always `1`. The `DB_PROVIDER`, the name of the database (`MAXMIND_DB_VARIANT`, `IP2LOCATION_DB_CODE` or `DB_NAME`) and its file format, `mmdb` or `bin`. |
| `atlas_database_build_timestamp_seconds` | gauge | | When the database that is served was built, as a Unix time. It changes when an update installs a newer database. |
| `atlas_database_update_runs_total` | counter | `outcome` | Runs of the updater: `ok` (the database is current or was updated), `held_back` (the provider may not be asked yet, see [Configuration](#configuration)) or `failed` |
| `atlas_build_info` | gauge | `version` | Always `1`, the version of Atlas |

`lookup_type` is one of the values of `lookup_type` in [API](#api), `raw` included, so the lookups of
each type are series of their own. Every series is there from the start, at `0`. A lookup answered
with `400` is only counted in `atlas_lookup_errors_total`, without its lookup type.

Some queries:

```promql
# Lookups per second, by lookup type
sum by (lookup_type) (rate(atlas_lookup_requests_total[5m]))

# Share of the lookups that are raw lookups
sum(rate(atlas_lookup_requests_total{lookup_type="raw"}[5m])) / sum(rate(atlas_lookup_requests_total[5m]))

# 99th percentile of the lookup time, by lookup type
histogram_quantile(0.99, sum by (lookup_type, le) (rate(atlas_lookup_duration_seconds_bucket[5m])))

# Age of the database in days, to alert on a database that stopped being updated
(time() - atlas_database_build_timestamp_seconds) / 86400

# Failed update runs in the last day
increase(atlas_database_update_runs_total{outcome="failed"}[1d])
```

Counting costs a lookup two reads of the clock and three additions to counters of its own worker
thread, about 50 ns on an Apple M1. The rest is done when Prometheus scrapes the endpoint, on a
thread of its own.

## Deploying

Ready to use examples:

- **Docker Compose:** [`examples/compose.yaml`](examples/compose.yaml) with MaxMind,
  [`examples/compose-ip2location.yaml`](examples/compose-ip2location.yaml) with IP2Location
- **Kubernetes:** [`examples/kubernetes.yaml`](examples/kubernetes.yaml), with MaxMind
- **Fly.io:** [`fly.toml`](fly.toml), the configuration of the live demo

### What to know before you write your own

- **Port:** Atlas listens on `0.0.0.0:8080` (`HOST`, `PORT`). With metrics enabled, it also
  listens on `METRICS_PORT`, `9090` by default, see [Metrics](#metrics).
- **No authentication and no rate limiting.** Keep it on a private network, next to the services
  that call it. Do not expose it to the internet.
- **Startup:** Atlas only starts listening once a database is loaded. On an empty `DB_PATH` it
  downloads one first, so allow for that in startup probes. If no database can be loaded or
  downloaded, for example because the credentials are missing, the process exits with an error.
- **Storage:** `DB_PATH` (`/opt/atlas/db` in the image) is the only place Atlas writes to. Mount a
  persistent volume there, otherwise every restart downloads the database again, and MaxMind and
  IP2Location limit how often an account may download. The rest of the filesystem can be read-only.
- **One volume per instance.** Do not share a `DB_PATH` between running instances.
- **User:** the container runs as `65534:65534`, and the volume must be writable for it
  (`fsGroup: 65534` on Kubernetes).
- **Memory:** the whole database is held in memory, and twice while an update is swapped in. Plan
  for about twice the size of the database file (`.mmdb` or `.bin`). The demo serves
  `GeoLite2-City` on a 256 MB machine.
- **No shell in the image.** It is built on [distroless](https://github.com/GoogleContainerTools/distroless),
  so `docker exec ... sh` and health checks that run a command inside the container do not work.
  Use HTTP checks against `/health`.
- **Updates:** Atlas checks for a new database every `DB_UPDATE_INTERVAL_SECONDS` and retries after
  5 minutes if that fails. Lookups keep being served from the current database meanwhile. An
  IP2Location package is checked at most once a day, also across restarts. A URL whose server
  sends the whole file at every check is checked at most once a day while Atlas runs, see
  [Configuration](#configuration).

### Choosing an image version

Pin a release tag, such as `alisinabh/atlas:v0.1.0`, and upgrade deliberately. Do not deploy `latest`.

To find the newest stable release, ask GitHub. Both of these skip pre-releases:

```
gh release view --repo alisinabh/atlas --json tagName --jq .tagName
curl -fsS https://api.github.com/repos/alisinabh/atlas/releases/latest | jq -r .tag_name
```

Every release `vX.Y.Z` has an image tag of the same name on [Docker Hub](https://hub.docker.com/r/alisinabh/atlas/tags).
The `main` tag follows the `main` branch and is for trying unreleased changes.

### Commands

The image runs `atlas`, which is the same as `atlas server`.

| Command | What it does |
|---|---|
| `atlas server` | Loads or downloads the database, then serves the API and keeps the database updated. |
| `atlas init` | Loads or downloads the database, then exits. Useful to fill a volume ahead of time. |
| `atlas spec` | Writes the OpenAPI specification to `openapi-spec.json` in the current directory. |

To run another command in the container, name the binary:
`docker run ... alisinabh/atlas:v0.1.0 atlas init`, or `args: ["atlas", "init"]` on Kubernetes.

`atlas spec` needs a writable working directory, which the image does not have. Run it from a source
build, or fetch `/api-docs/openapi.json` from a running instance instead.

### Compiling from source

With `rustc` and `cargo` installed, clone the repository and run:

```
cargo build --release
```

The binary is `target/release/atlas`. Set `DB_PATH` to a directory you can write to; it is created
on startup if it does not exist.

## Configuration

Atlas is configured through environment variables only.

| Variable | Default | Description |
|---|---|---|
| `DB_PROVIDER` | `maxmind` | Where the database is downloaded from: `maxmind`, `ip2location` or `url`. Only the variables of that provider are read. Any other value stops Atlas at startup. |
| `MAXMIND_ACCOUNT_ID` | | MaxMind account ID. Needed whenever a database has to be downloaded. |
| `MAXMIND_LICENSE_KEY` | | MaxMind license key, generated in the MaxMind portal. Needed whenever a database has to be downloaded. |
| `MAXMIND_DB_VARIANT` | `GeoLite2-City` | The MaxMind edition ID of the database to serve. |
| `MAXMIND_DB_DOWNLOAD_URL` | MaxMind's download URL | Only change it if you download from a mirror. The mirror must name the archive as MaxMind does, `{MAXMIND_DB_VARIANT}_{version}.tar.gz` in the `Content-Disposition` header; an archive of another name is refused. `{VARIANT}` is replaced by `MAXMIND_DB_VARIANT`. Must be `https`; plain `http` is only accepted for `localhost` unless `MAXMIND_DB_DOWNLOAD_ALLOW_HTTP` is set. The default is `https://download.maxmind.com/geoip/databases/{VARIANT}/download?suffix=tar.gz`. |
| `MAXMIND_DB_DOWNLOAD_ALLOW_HTTP` | `false` | `true` allows a plain `http` download URL for any host, for example a mirror on your local network. Your MaxMind credentials are then sent unencrypted. |
| `IP2LOCATION_TOKEN` | | IP2Location download token of your account. Needed whenever a database has to be downloaded. |
| `IP2LOCATION_DB_CODE` | `DB11LITEMMDB` | The IP2Location package code of the database to serve. It must be a package in MMDB or in BIN format, so a code that ends in `MMDB`, `BIN` or `BINIPV6`. |
| `IP2LOCATION_DB_DOWNLOAD_URL` | IP2Location's download URL | Only change it if you download from a mirror. `{TOKEN}` is replaced by `IP2LOCATION_TOKEN` and `{CODE}` by `IP2LOCATION_DB_CODE`. Must be `https`; plain `http` is only accepted for `localhost`. The default is `https://www.ip2location.com/download?token={TOKEN}&file={CODE}`. |
| `DB_DOWNLOAD_URL` | | Required with `DB_PROVIDER=url`: the URL of the database file, or of an archive of it, see [A database from a URL](#a-database-from-a-url). Must be `https`; plain `http` is only accepted for `localhost` unless `DB_DOWNLOAD_ALLOW_HTTP` is set. The URL may hold a token: Atlas prints the scheme, host and port of the URL and nothing else of it. When the server answers with text in place of a database, the start of that text is printed with everything blanked out that is part of the user, password, path or query of the URL, in any letter case and percent-encoded or not, down to runs of four letters and digits. A part of the URL that is shorter than four characters is not hidden when a server echoes it. |
| `DB_NAME` | | Required with `DB_PROVIDER=url`: the name the database is installed under in `DB_PATH`. At most 64 letters, digits and hyphens, starting with a letter or a digit. It is used in lower case. A name stands for one database: give another database another name. |
| `DB_DOWNLOAD_ALLOW_HTTP` | `false` | With `DB_PROVIDER=url`: `true` allows a plain `http` `DB_DOWNLOAD_URL` for any host, for example a mirror on your local network. The URL, with any token in it, is then sent unencrypted, and so is the database. A redirect is then only followed to the host and port of `DB_DOWNLOAD_URL`, also for an `https` URL; the same holds for an `http` URL for `localhost`. An empty value counts as not set. |
| `DB_PATH` | `/opt/atlas/db` | Directory the databases are stored in. |
| `DB_REMOVE_OLD_VERSIONS` | `false` | `true` removes every other `{MAXMIND_DB_VARIANT}_*` directory (`{IP2LOCATION_DB_CODE}_*` for IP2Location, `{DB_NAME}_*` for a URL) in `DB_PATH` once a database is loaded, at startup and after each update. This keeps leftovers of failed updates from filling the disk. By default only the version that an update has just replaced is removed. |
| `DB_UPDATE_INTERVAL_SECONDS` | `86400` | How often to check for a new database, in seconds. |
| `HOST` | `0.0.0.0` | Address to listen on. |
| `PORT` | `8080` | Port to listen on. |
| `SWAGGER_UI_ENABLED` | `false` | `true` serves Swagger UI at `/swagger-ui/` and the specification at `/api-docs/openapi.json`. |
| `LOOKUP_CACHE_MAX_AGE_SECONDS` | `3600` | How long clients and proxies may cache lookup responses, sent as `Cache-Control: public, max-age=...`. `0` sends no `Cache-Control` header. |
| `METRICS_ENABLED` | `false` | `true` serves Prometheus metrics at `/metrics` on `METRICS_PORT`, see [Metrics](#metrics). |
| `METRICS_PORT` | `9090` | Port of the metrics, on the address of `HOST`. Must differ from `PORT`. Only read with `METRICS_ENABLED=true`. |

Boolean values must be exactly `true` or `false`. An invalid value stops Atlas at startup with an error
that names the variable.

The credentials are not needed while a usable database is already in `DB_PATH`, but without them it is
never updated.

With `DB_PROVIDER=ip2location`, Atlas serves IP2Location's packages in MMDB format. These three
were downloaded from IP2Location's service and looked up on 2026-12-14:

| Package | `IP2LOCATION_DB_CODE` | Lookup types that answer |
|---|---|---|
| LITE DB1, country | `DB1LITEMMDB` | `country`, `raw` |
| LITE DB11, city | `DB11LITEMMDB` (the default) | `city`, `country`, `raw` |
| LITE ASN | `DBASNLITEMMDB` | `asn`, `raw` |

The files have the record layout of MaxMind's GeoLite2 Country, City and ASN databases and hold
IPv4 and IPv6 addresses. A record of `DB11LITEMMDB` has fewer fields than one of GeoLite2 City: no
`location.accuracy_radius`, no `location.metro_code`, no `traits` and no `represented_country`.
The name of a city is in English only, and `postal.code` is `-` where IP2Location has no postal
code.

A free account can download the LITE packages DB1, DB3, DB5, DB11 and ASN. There is no LITE DB9.
DB3 and DB5 were not tried in MMDB format. IP2Location answers the code of a package that it does
not have, such as `DB9LITEMMDB`, with status 404. Atlas then stops with this error:

```
Bad download response status code: 404 Not Found. The download server does not know the package DB9LITEMMDB, check IP2LOCATION_DB_CODE
```

Atlas also serves the packages in IP2Location's own BIN format, such as `DB11LITEBIN`,
`DB11LITEBINIPV6` and the IP2Proxy package `PX11LITEBIN`. They are answered by the lookup types
`ip2location` and `ip2proxy`, which return the fields that the package has under IP2Location's names
(`country_code`, `country_name`, `region_name`, `city_name`, `latitude`, `longitude`, ...), with the
values as they are stored: a range without data has `-` in its text fields and `0.0` as `latitude`
and `longitude`, and `elevation` is `null` if no number is stored for it. `ip2proxy` adds
`is_proxy`, which is `0` for an address that is no proxy, `2` for a data center, a search engine
robot or an AI crawler, and `1` for any other proxy. A 6to4 or Teredo address is looked up as the
IPv4 address that it holds, and its result is `null` if that address is not publicly routable. The
GeoIP2 lookup types such as `city` return `null` for a BIN package. Atlas does not start with the
code of a CSV package.

These BIN packages were downloaded and looked up in the run of 2026-12-14:

| Package | `IP2LOCATION_DB_CODE` | Lookup types that answer |
|---|---|---|
| LITE DB11 | `DB11LITEBIN` | `ip2location`, `raw` |
| LITE DB11 with IPv6 | `DB11LITEBINIPV6` | `ip2location`, `raw` |
| IP2Proxy LITE PX12 | `PX12LITEBIN` | `ip2proxy`, `raw` |
| LITE ASN | `DBASNLITEBIN` | `ip2location`, `raw` |

`DB11LITEBIN` holds IPv4 addresses only: an IPv6 address that is not looked up as an IPv4 address
has the result `null` there. `PX12LITEBIN` holds IPv4 and IPv6 addresses, and its file had 1.6 GB.
The LITE proxy data only had the `proxy_type` `PUB`, so `is_proxy` was `0` or `1` and never `2`.

`DBASNLITEBIN` is a file of the package type DB26. It is answered by `ip2location` with every
field of that type, and only `asn` and `as` hold data: the other text fields are `-`, and
`latitude`, `longitude` and `elevation` are `0.0`. The `asn` lookup type answers `DBASNLITEMMDB`,
not this file.

According to [IP2Location's FAQ](https://lite.ip2location.com/faq), the LITE packages are updated on
the 1st and the 15th of a month. Atlas only learns the version of a package by downloading the whole
archive, and every download counts against the download limit of your account. So it does not check a
LITE package (a `DB...LITE...` code) before its database is 13 days old, and it checks any
IP2Location package at most once a day, however short `DB_UPDATE_INTERVAL_SECONDS` is and whether
the check succeeds or not.

That day also holds across a restart. Before Atlas asks IP2Location for a package, it writes the
time into the file `last-check` next to the database in `DB_PATH`. A restart within a day of that
time loads the database and sends no request, and the check is made when the rest of that day is
over. In the run of 2026-12-14, two restarts after a download of `DB1LITEMMDB` sent none. A
database without that file, or with one that Atlas cannot read, is checked by the first update
after a start, and so is one whose file holds a time ahead of the clock. Remove the file to have
the next start check at once.

A check that fails counts too, because IP2Location was asked. An attempt that cannot connect to
IP2Location is not counted, neither while Atlas runs nor by a restart: it is made again 5 minutes
later. An attempt without a token sends no request and writes no time, so a restart with the token
checks at once. A restart always downloads if there is no usable database in `DB_PATH`.

With `DB_PROVIDER=url`, the version of a database is its build date, and it is installed as
`{DB_NAME}_{YYYYMMDD}/{DB_NAME}.mmdb` or `.bin`. Atlas stores the `ETag` and `Last-Modified` headers
of a download next to the database, in the file `http-validators`, and sends them back with the next
check. A server that supports such conditional requests answers `304 Not Modified` for a file that
has not changed, and nothing is downloaded. A server that sends neither header, or does not look at
them, sends the whole file at every check. Atlas then installs it if its build date is not the one
of the installed database, and makes such a check at most once a day, however short
`DB_UPDATE_INTERVAL_SECONDS` is. The same holds after a download that could not be used. A check
that this limit holds back is made when the day is over. The limit is not kept across a restart: the
first check after a restart downloads the whole file from such a server. A file with the build date
of the installed database and other content is not installed. A file with an older build date than
the installed one is installed, unless `DB_PATH` still holds a directory of that build date: the
server says which release is current. A restart does not wait: it downloads if there is no usable
database in `DB_PATH`.

The stored headers are those of one URL: `http-validators` also holds a fingerprint of the URL they
were sent for, a 64-bit hash that is not a secure one. After `DB_DOWNLOAD_URL` has changed, the
first check downloads the whole file, and Atlas installs it if `DB_PATH` holds no directory of its
build date. The checks after that are conditional again.

## Common mistakes

- **Every result is `null`.** The lookup type does not match the database. `asn`, `isp` and the other
  types each need an instance with the matching `MAXMIND_DB_VARIANT`, or with IP2Location the
  matching `IP2LOCATION_DB_CODE`, see [Providers](#providers). A BIN package answers `ip2location`
  or `ip2proxy`, not `city`. A file from a URL that does not have MaxMind's record layout only
  answers `raw`.
- **The container restarts in a loop on first start.** It has no database and cannot download one.
  Check `MAXMIND_ACCOUNT_ID` and `MAXMIND_LICENSE_KEY`, or with IP2Location `IP2LOCATION_TOKEN` and
  `IP2LOCATION_DB_CODE`, or with `DB_PROVIDER=url` `DB_NAME` and `DB_DOWNLOAD_URL`, and that the
  volume is writable for user `65534`.
- **A database from a URL that is never updated.** A URL that names a release, as the month in a
  DB-IP Lite URL does, does not lead to the next release. Change `DB_DOWNLOAD_URL` when a new one
  is out.
- **Another database under the same `DB_NAME`.** If you point `DB_DOWNLOAD_URL` at another database,
  give it another `DB_NAME` too. Atlas takes a file under the same name for a release of the
  installed database, and does not install it if it has the same build date. On a filesystem that
  ignores upper and lower case, a directory in `DB_PATH` whose name differs from
  `{DB_NAME}_{YYYYMMDD}` only in case stops the download with an error that names it: remove that
  directory or choose another `DB_NAME`.
- **A health check that runs `curl` or `wget` inside the container.** The image has neither. Check
  `/health` over HTTP from outside the container.
- **No volume on `DB_PATH`.** The database is downloaded again on every restart.
- **Deploying `latest`.** Pin a release, see [Choosing an image version](#choosing-an-image-version).
- **Exposing Atlas publicly.** It has no authentication.

## Contribution

Contributions to Atlas are very welcome! Before undertaking any substantial work, please consider
opening an issue to discuss ideas and planned approaches so we can ensure we keep progress moving
in the same direction. Always remember to be respectful of others.

## License

[Apache License 2.0](/LICENSE)
