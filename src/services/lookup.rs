use super::bad_request;
use crate::database::Database;
use crate::engine::{Engine, LookupType};
use crate::metrics::Metrics;
use crate::models::LookupResponseModel;

use actix_web::http::header::{CacheControl, CacheDirective, ContentType};
use actix_web::{HttpResponse, Responder, get, web};
use std::io::Write;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

const MAX_IP_ADDRESSES: usize = 50;

/// What the body reserves per address: a GeoLite2-City record with its key. A smaller record
/// only leaves address space unused.
const BODY_BYTES_PER_ADDRESS: usize = 1536;

/// Settings of the lookup endpoint, must be registered as app data
#[derive(Debug, Clone)]
pub struct LookupSettings {
    /// `max-age` of the `Cache-Control` response header in seconds, `0` disables the header.
    ///
    /// Results only change when the database is updated, so clients may cache them for a while.
    pub cache_max_age: u32,
    /// Where lookups are counted, `None` if metrics are disabled
    pub metrics: Option<Arc<Metrics>>,
}

/// The `code` of a lookup answered with `400`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    InvalidIp,
    TooManyIps,
    InvalidLookupType,
}

impl ErrorCode {
    /// Every code, in the order of declaration: `ALL[code as usize] == code`
    pub const ALL: [Self; 3] = [Self::InvalidIp, Self::TooManyIps, Self::InvalidLookupType];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidIp => "INVALID_IP",
            Self::TooManyIps => "TOO_MANY_IPS",
            Self::InvalidLookupType => "INVALID_LOOKUP_TYPE",
        }
    }
}

/// Lookup information on many IP addresses at once
///
/// ## Path Parameters
///
/// ### Lookup Type (`lookup_type`)
///
/// Type of the lookup. Must be one of the below values, otherwise `INVALID_LOOKUP_TYPE` is
/// returned. If the database does not contain data for the lookup type (e.g. `isp` on a City
/// database, or `city` on an IP2Location database in BIN format) every result is `null`.
///
/// * `anonymous_ip`
///
/// * `asn`
///
/// * `city`
///
/// * `connection_type`
///
/// * `country`
///
/// * `density_income`
///
/// * `enterprise`
///
/// * `ip2location`: for an IP2Location database in BIN format. The result has the fields of the
///   package of the database (`country_code`, `country_name`, `region_name`, `city_name`,
///   `latitude`, `longitude`, ...) with the values as they are stored: text without data is
///   `-`, and `latitude` and `longitude` without data are `0.0`. `elevation` is `null` if no
///   number is stored for it. `raw` returns the same result.
///
/// * `ip2proxy`: for an IP2Proxy database in BIN format. The result has the fields of the
///   package of the database (`country_code`, `country_name`, `proxy_type`, ...) with the values
///   as they are stored, so text without data is `-`, and `is_proxy`. `raw` returns the same
///   result.
///
/// * `isp`
///
/// * `raw`: the record as it is stored in the database, whatever its fields are, for databases
///   that do not have the record layout of MaxMind's GeoIP2 databases. Byte strings are returned
///   as arrays of numbers, integers of up to 128 bits in full, and floats that are infinite or
///   not a number as `null`. A record need not be an object, a key that is stored twice is
///   returned twice, and only an empty object counts as a record without data.
///
/// ### IP or IP Addresses (`ip_addresses`)
///
/// Either a single IP Address (V4 or V6) or a list of comma (`,`) separated IP Addresses.
/// Surrounding whitespace is ignored. At most 50 addresses are allowed per request.
///
/// Example: `1.1.1.1,2.2.2.2`
///
/// ## Response
///
/// `results` maps every requested IP Address to its lookup result. Duplicate addresses appear
/// once. The result is `null` if:
///
/// * the address is not in the database
///
/// * the database has no data for the lookup type
///
/// * the result would be longer than 64 KiB
///
/// * the address is private, loopback, link-local, multicast, reserved or otherwise not publicly
///   routable (IPv4-mapped IPv6 addresses are checked as IPv4). An IP2Location database in BIN
///   format looks a 6to4 (`2002::/16`) or Teredo (`2001::/32`) address up as the IPv4 address
///   that it holds, so there such an address is checked as IPv4 as well.
///
/// Responses carry a `Cache-Control` header (one hour by default) unless caching is disabled with
/// `LOOKUP_CACHE_MAX_AGE_SECONDS=0`.
///
/// ## Errors
///
/// A `400` response contains `{"error": {"message": ..., "code": ...}}` with one of these codes:
///
/// * `INVALID_IP`: an entry is not a valid IP Address, including empty entries such as a
///   trailing comma
///
/// * `TOO_MANY_IPS`: more than 50 addresses were requested
///
/// * `INVALID_LOOKUP_TYPE`: `lookup_type` is not one of the values above
#[utoipa::path(
    get,
    path = "/geoip/lookup/{lookup_type}/{ip_addresses}",
    operation_id = "lookup",
    tag = "GeoIP",
    responses(
        (status = 200, description = "Ok", body = LookupResponseModel),
        (status = 400, description = "Invalid request, see `error.code`")
    ),
    params(
        ("lookup_type" = String, Path, description = "Type of the lookup", example = "city"),
        ("ip_addresses" = String, Path, description = "List of ip addresses separated by comma", example = "4.2.2.4")
    )
)]
#[get("/geoip/lookup/{lookup_type}/{ip_addresses}")]
async fn handle(
    data: web::Data<Database>,
    settings: web::Data<LookupSettings>,
    path: web::Path<(String, String)>,
) -> impl Responder {
    // Without metrics, this check is all that they cost
    let started = settings.metrics.is_some().then(Instant::now);
    let (lookup_type, ip_addresses) = path.into_inner();

    // Bail out before parsing anything if there are too many entries
    let ip_addresses: Vec<&str> = ip_addresses.split(',').take(MAX_IP_ADDRESSES + 1).collect();

    if ip_addresses.len() > MAX_IP_ADDRESSES {
        return error(
            &settings,
            "Too many IP Addresses".to_string(),
            ErrorCode::TooManyIps,
        );
    }

    let ip_addresses: Vec<IpAddr> = match ip_addresses
        .into_iter()
        .map(str::trim)
        .map(parse_ip_address)
        .collect()
    {
        Ok(ip_addresses) => ip_addresses,
        Err(message) => return error(&settings, message, ErrorCode::InvalidIp),
    };

    let Ok(lookup_type) = lookup_type.parse::<LookupType>() else {
        return error(
            &settings,
            "invalid lookup_type".to_string(),
            ErrorCode::InvalidLookupType,
        );
    };

    let db = data.current();
    let body = response_body(&db.engine, lookup_type, &ip_addresses);

    if let (Some(metrics), Some(started)) = (&settings.metrics, started) {
        metrics.record_lookup(lookup_type, ip_addresses.len(), started.elapsed());
    }

    let mut response = HttpResponse::Ok();

    if settings.cache_max_age > 0 {
        response.insert_header(CacheControl(vec![
            CacheDirective::Public,
            CacheDirective::MaxAge(settings.cache_max_age),
        ]));
    }

    response.content_type(ContentType::json()).body(body)
}

/// The body of a lookup response, in the shape of `LookupResponseModel`.
///
/// Written by hand, so the engine can write its records straight into the body.
pub fn response_body(engine: &Engine, lookup_type: LookupType, ip_addresses: &[IpAddr]) -> Vec<u8> {
    // Sized up front, so the body does not grow by doubling while the records are written
    let mut body = Vec::with_capacity(128 + BODY_BYTES_PER_ADDRESS * ip_addresses.len());

    body.extend_from_slice(b"{\"results\":");
    engine.write_results(lookup_type, ip_addresses, &mut body);
    write!(body, ",\"database_build_epoch\":{}}}", engine.build_epoch())
        .expect("writing to a Vec cannot fail");

    body
}

/// A `400` response, counted if metrics are enabled
fn error(settings: &LookupSettings, message: String, code: ErrorCode) -> HttpResponse {
    if let Some(metrics) = &settings.metrics {
        metrics.record_lookup_error(code);
    }

    bad_request(message, code.as_str().to_string())
}

/// Returns the error message on failure, its code is `INVALID_IP`
fn parse_ip_address(ip_address: &str) -> Result<IpAddr, String> {
    ip_address
        .parse()
        .map_err(|_| format!("Invalid IP Address {ip_address:?}"))
}
