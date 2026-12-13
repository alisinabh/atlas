# Atlas

<img height="160" align="right" src="https://github.com/alisinabh/atlas/raw/main/assets/atlas-logo.png" alt="Atlas">

[![Atlas CI](https://github.com/alisinabh/atlas-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/alisinabh/atlas-rs)
[![Docker image version](https://img.shields.io/docker/v/alisinabh/atlas?sort=semver&label=docker)](https://hub.docker.com/r/alisinabh/atlas)
[![Docker image size](https://img.shields.io/docker/image-size/alisinabh/atlas?sort=semver)](https://hub.docker.com/r/alisinabh/atlas)
[![Docker pulls](https://img.shields.io/docker/pulls/alisinabh/atlas)](https://hub.docker.com/r/alisinabh/atlas)

Atlas is a GeoIP HTTP service built in Rust. It downloads a [MaxMind](https://www.maxmind.com) database
or an [IP2Location](https://www.ip2location.com) package, chosen with `DB_PROVIDER`, keeps it up to
date and answers IP geolocation lookups over a very simple HTTP API, so your services get current IP
data without handling database files themselves.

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

- Automatic database updates: downloads MaxMind's GeoIP databases or IP2Location's packages and keeps them current.
- Dead-simple HTTP API: one lookup endpoint, up to 50 addresses per request.
- Low memory footprint: a single small binary; the database is the only sizeable thing it holds in memory.
- Configurable: choose the provider, then the MaxMind edition (GeoLite2, GeoIP2, Enterprise, ISP, ...)
  or the IP2Location package to serve.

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

Every variable is described under [Configuration](#configuration).

IP2Location support is not in a release yet: until a release includes it, use the `main` image tag,
see [Choosing an image version](#choosing-an-image-version). Atlas was run against IP2Location's
service on 2026-12-14, with the download token of a free account: `DB1LITEMMDB`, `DB11LITEMMDB`
and `DBASNLITEMMDB` were downloaded, installed and looked up, and each answered the lookup types
that the table gives it. The download limit of the account was not reached in that run, so what
the service answers beyond the limit has not been seen. Atlas prints the start of any text that
the service sends in place of an archive. See [Configuration](#configuration) for what the files
hold.

The run also covered the BIN packages `DB11LITEBIN`, `DB11LITEBINIPV6`, `PX12LITEBIN` and
`DBASNLITEBIN`. On these four files, Atlas and IP2Location's official Go libraries gave the same
answer in 96,801,302 lookups: the first and the last address of every range, and random addresses.
So the package types DB11, DB26, which is the type of the ASN file, and PX12 have met real data,
and DB1 and PX1 had before. The fields of the other types rest on the tables of those libraries.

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

## API

### `GET /geoip/lookup/{lookup_type}/{ip_addresses}`

`ip_addresses` is one IPv4 or IPv6 address, or up to 50 of them separated by commas.

`lookup_type` selects the kind of record. An Atlas instance serves **one** database
(`MAXMIND_DB_VARIANT`, or `IP2LOCATION_DB_CODE` with `DB_PROVIDER=ip2location`), so the lookup type
has to match it:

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

## Deploying

Ready to use examples:

- **Docker Compose:** [`examples/compose.yaml`](examples/compose.yaml) with MaxMind,
  [`examples/compose-ip2location.yaml`](examples/compose-ip2location.yaml) with IP2Location
- **Kubernetes:** [`examples/kubernetes.yaml`](examples/kubernetes.yaml), with MaxMind
- **Fly.io:** [`fly.toml`](fly.toml), the configuration of the live demo

### What to know before you write your own

- **Port:** Atlas listens on `0.0.0.0:8080` (`HOST`, `PORT`).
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
  IP2Location package is checked at most once a day, also across restarts, see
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
| `DB_PROVIDER` | `maxmind` | Where the database is downloaded from: `maxmind` or `ip2location`. Only the variables of that provider are read. Any other value stops Atlas at startup. |
| `MAXMIND_ACCOUNT_ID` | | MaxMind account ID. Needed whenever a database has to be downloaded. |
| `MAXMIND_LICENSE_KEY` | | MaxMind license key, generated in the MaxMind portal. Needed whenever a database has to be downloaded. |
| `MAXMIND_DB_VARIANT` | `GeoLite2-City` | The MaxMind edition ID of the database to serve. |
| `MAXMIND_DB_DOWNLOAD_URL` | MaxMind's download URL | Only change it if you download from a mirror. The mirror must name the archive as MaxMind does, `{MAXMIND_DB_VARIANT}_{version}.tar.gz` in the `Content-Disposition` header; an archive of another name is refused. `{VARIANT}` is replaced by `MAXMIND_DB_VARIANT`. Must be `https`; plain `http` is only accepted for `localhost` unless `MAXMIND_DB_DOWNLOAD_ALLOW_HTTP` is set. The default is `https://download.maxmind.com/geoip/databases/{VARIANT}/download?suffix=tar.gz`. |
| `MAXMIND_DB_DOWNLOAD_ALLOW_HTTP` | `false` | `true` allows a plain `http` download URL for any host, for example a mirror on your local network. Your MaxMind credentials are then sent unencrypted. |
| `IP2LOCATION_TOKEN` | | IP2Location download token of your account. Needed whenever a database has to be downloaded. |
| `IP2LOCATION_DB_CODE` | `DB11LITEMMDB` | The IP2Location package code of the database to serve. It must be a package in MMDB or in BIN format, so a code that ends in `MMDB`, `BIN` or `BINIPV6`. |
| `IP2LOCATION_DB_DOWNLOAD_URL` | IP2Location's download URL | Only change it if you download from a mirror. `{TOKEN}` is replaced by `IP2LOCATION_TOKEN` and `{CODE}` by `IP2LOCATION_DB_CODE`. Must be `https`; plain `http` is only accepted for `localhost`. The default is `https://www.ip2location.com/download?token={TOKEN}&file={CODE}`. |
| `DB_PATH` | `/opt/atlas/db` | Directory the databases are stored in. |
| `DB_REMOVE_OLD_VERSIONS` | `false` | `true` removes every other `{MAXMIND_DB_VARIANT}_*` directory (`{IP2LOCATION_DB_CODE}_*` for IP2Location) in `DB_PATH` once a database is loaded, at startup and after each update. This keeps leftovers of failed updates from filling the disk. By default only the version that an update has just replaced is removed. |
| `DB_UPDATE_INTERVAL_SECONDS` | `86400` | How often to check for a new database, in seconds. |
| `HOST` | `0.0.0.0` | Address to listen on. |
| `PORT` | `8080` | Port to listen on. |
| `SWAGGER_UI_ENABLED` | `false` | `true` serves Swagger UI at `/swagger-ui/` and the specification at `/api-docs/openapi.json`. |
| `LOOKUP_CACHE_MAX_AGE_SECONDS` | `3600` | How long clients and proxies may cache lookup responses, sent as `Cache-Control: public, max-age=...`. `0` sends no `Cache-Control` header. |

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

## Common mistakes

- **Every result is `null`.** The lookup type does not match the database. `asn`, `isp` and the other
  types each need an instance with the matching `MAXMIND_DB_VARIANT`, or with IP2Location the
  matching `IP2LOCATION_DB_CODE`, see [Providers](#providers). A BIN package answers `ip2location`
  or `ip2proxy`, not `city`.
- **The container restarts in a loop on first start.** It has no database and cannot download one.
  Check `MAXMIND_ACCOUNT_ID` and `MAXMIND_LICENSE_KEY`, or with IP2Location `IP2LOCATION_TOKEN` and
  `IP2LOCATION_DB_CODE`, and that the volume is writable for user `65534`.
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
