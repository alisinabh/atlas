# Configuration

Atlas is configured through environment variables only.

## Variables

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
| `DB_DOWNLOAD_URL` | | Required with `DB_PROVIDER=url`: the URL of the database file, or of an archive of it, see [A database from a URL](../README.md#a-database-from-a-url). Must be `https`; plain `http` is only accepted for `localhost` unless `DB_DOWNLOAD_ALLOW_HTTP` is set. The URL may hold a token: Atlas prints the scheme, host and port of the URL and nothing else of it. When the server answers with text in place of a database, the start of that text is printed with everything blanked out that is part of the user, password, path or query of the URL, in any letter case and percent-encoded or not, down to runs of four letters and digits. A part of the URL that is shorter than four characters is not hidden when a server echoes it. |
| `DB_NAME` | | Required with `DB_PROVIDER=url`: the name the database is installed under in `DB_PATH`. At most 64 letters, digits and hyphens, starting with a letter or a digit. It is used in lower case. A name stands for one database: give another database another name. |
| `DB_DOWNLOAD_ALLOW_HTTP` | `false` | With `DB_PROVIDER=url`: `true` allows a plain `http` `DB_DOWNLOAD_URL` for any host, for example a mirror on your local network. The URL, with any token in it, is then sent unencrypted, and so is the database. A redirect is then only followed to the host and port of `DB_DOWNLOAD_URL`, also for an `https` URL; the same holds for an `http` URL for `localhost`. An empty value counts as not set. |
| `DB_PATH` | `/opt/atlas/db` | Directory the databases are stored in. |
| `DB_REMOVE_OLD_VERSIONS` | `false` | `true` removes every other `{MAXMIND_DB_VARIANT}_*` directory (`{IP2LOCATION_DB_CODE}_*` for IP2Location, `{DB_NAME}_*` for a URL) in `DB_PATH` once a database is loaded, at startup and after each update. This keeps leftovers of failed updates from filling the disk. By default only the version that an update has just replaced is removed. |
| `DB_UPDATE_INTERVAL_SECONDS` | `86400` | How often to check for a new database, in seconds. |
| `HOST` | `0.0.0.0` | Address to listen on. |
| `PORT` | `8080` | Port to listen on. |
| `SWAGGER_UI_ENABLED` | `false` | `true` serves Swagger UI at `/swagger-ui/` and the specification at `/api-docs/openapi.json`. |
| `LOOKUP_CACHE_MAX_AGE_SECONDS` | `3600` | How long clients and proxies may cache lookup responses, sent as `Cache-Control: public, max-age=...`. `0` sends no `Cache-Control` header. |
| `METRICS_ENABLED` | `false` | `true` serves Prometheus metrics at `/metrics` on `METRICS_PORT`, see [Metrics](METRICS.md). |
| `METRICS_PORT` | `9090` | Port of the metrics, on the address of `HOST`. Must differ from `PORT`. Only read with `METRICS_ENABLED=true`. |

Boolean values must be exactly `true` or `false`. An invalid value stops Atlas at startup with an error
that names the variable.

The credentials are not needed while a usable database is already in `DB_PATH`, but without them it is
never updated.

## Examples

### IP2Location

You need an IP2Location account and its download token. The
[LITE](https://lite.ip2location.com) packages are free.

```
docker run --rm \
  -e DB_PROVIDER=ip2location \
  -e IP2LOCATION_TOKEN={download token here} \
  -e IP2LOCATION_DB_CODE=DB11LITEMMDB \
  -p 8080:8080 \
  alisinabh/atlas:v0.2.0
```

`DB11LITEMMDB`, the default, answers `city` and `country`. For the other packages, see
[IP2Location packages](#ip2location-packages). IP2Location limits how often a file can be
downloaded, and without a volume on `DB_PATH` every start downloads the package again.
[`examples/compose-ip2location.yaml`](../examples/compose-ip2location.yaml) keeps the database on a
volume. IP2Location LITE requires attribution, see
[Database licences](../README.md#database-licences).

### DB-IP Lite, without an account

The [quick start](../README.md#quick-start) runs Atlas with the free
[DB-IP Lite](https://db-ip.com/db/lite.php) City database through `DB_PROVIDER=url`, which needs no
account.

DB-IP names each monthly release by its month and removes old ones, so `$(date -u +%Y-%m)` puts the
current month into the URL. If the download fails in the first days of a month, the new release may
not be out yet: use the month before. Atlas downloads the database, about 60 MB, before it starts
listening. DB-IP Lite requires attribution, see [Database licences](../README.md#database-licences).

### MaxMind

You need an account ID and license key. GeoLite2 databases are free:
https://dev.maxmind.com/geoip/geolite2-free-geolocation-data

```
docker run --rm \
  -e MAXMIND_ACCOUNT_ID={account id here} \
  -e MAXMIND_LICENSE_KEY={license key here} \
  -p 8080:8080 \
  alisinabh/atlas:v0.2.0
```

## IP2Location packages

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

## How often an IP2Location package is checked

According to [IP2Location's FAQ](https://lite.ip2location.com/faq), the LITE packages are updated on
the 1st and the 15th of a month, and downloads are limited, see
[Providers](../README.md#providers). So Atlas does not check a LITE package (a `DB...LITE...` code)
before its database is 13 days old, and it checks any IP2Location package at most once a day,
however short `DB_UPDATE_INTERVAL_SECONDS` is and whether the check succeeds or not.

A check only downloads an archive that has changed. IP2Location's storage sends an `ETag` and a
`Last-Modified` header with an archive. Atlas stores them next to the database in `DB_PATH`, in the
file `http-validators`, and sends them back with the next check. For an unchanged archive the
storage answers `304 Not Modified`, and nothing is downloaded. In a run of 2026-12-16, two checks
after a download of `DB1LITEMMDB` ended with that answer and received no archive. They were made due
by hand, by an older build time in the database and by removing the file `last-check`. A changed
archive is downloaded, and installed if its build date is not the one of the installed database. A
database without `http-validators`, or with one that Atlas cannot read, is downloaded once more by
its next check.

The same holds for a mirror that sends these headers. From one that does not, every check downloads
the whole archive. `http-validators` also holds a fingerprint of `IP2LOCATION_DB_DOWNLOAD_URL` as it
is configured, with `{TOKEN}` and `{CODE}` in it: after another URL is set, the next check downloads
the whole archive, and after another token is set it does not. The fingerprint is a 64-bit hash that
is not a secure one. So keep a secret out of the URL itself and use `{TOKEN}` for it.

The day between two checks also holds across a restart. Before Atlas asks IP2Location for a package,
it writes the time into the file `last-check` next to the database in `DB_PATH`. A restart within a
day of that time loads the database and sends no request, and the check is made when the rest of
that day is over. In the run of 2026-12-14, two restarts after a download of `DB1LITEMMDB` sent
none. A database without that file, or with one that Atlas cannot read, is checked by the first
update after a start, and so is one whose file holds a time ahead of the clock. Remove the file to
have the next start check at once.

A check that fails counts too, because IP2Location was asked. An attempt that cannot connect to
IP2Location is not counted, neither while Atlas runs nor by a restart: it is made again 5 minutes
later. An attempt without a token sends no request and writes no time, so a restart with the token
checks at once. A restart always downloads if there is no usable database in `DB_PATH`.

## Updates of a database from a URL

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
  matching `IP2LOCATION_DB_CODE`, see [Providers](../README.md#providers). A BIN package answers
  `ip2location` or `ip2proxy`, not `city`. A file from a URL that does not have MaxMind's record
  layout only answers `raw`.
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
- **Deploying `latest`.** Pin a release, see
  [Choosing an image version](../README.md#choosing-an-image-version).
- **Exposing Atlas publicly.** It has no authentication.
