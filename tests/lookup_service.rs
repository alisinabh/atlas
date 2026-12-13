mod common;

use actix_http::body::MessageBody;
use actix_web::dev::{Service, ServiceResponse};
use actix_web::http::{StatusCode, header};
use actix_web::{App, test, web::Data};
use atlas_rs::database::Database;
use atlas_rs::services::lookup::LookupSettings;
use serde_json::Value;

const DEFAULT_CACHE_MAX_AGE: u32 = 3600;

struct SetupResult<T> {
    service: T,
    app_data: Data<Database>,
}

async fn setup_with(
    variant: &str,
    cache_max_age: u32,
) -> SetupResult<
    impl Service<
        actix_http::Request,
        Error = actix_web::Error,
        Response = ServiceResponse<impl MessageBody>,
    >,
> {
    let source = common::source_without_credentials(variant);
    let app_data = atlas_rs::init_db("tests-data/", source, false)
        .await
        .unwrap();
    let service = test::init_service(
        App::new()
            .app_data(app_data.clone())
            .app_data(Data::new(LookupSettings { cache_max_age }))
            .service(atlas_rs::services::lookup::handle),
    )
    .await;

    SetupResult { service, app_data }
}

async fn setup_variant(
    variant: &str,
) -> SetupResult<
    impl Service<
        actix_http::Request,
        Error = actix_web::Error,
        Response = ServiceResponse<impl MessageBody>,
    >,
> {
    setup_with(variant, DEFAULT_CACHE_MAX_AGE).await
}

async fn setup() -> SetupResult<
    impl Service<
        actix_http::Request,
        Error = actix_web::Error,
        Response = ServiceResponse<impl MessageBody>,
    >,
> {
    setup_variant(common::CITY_VARIANT).await
}

/// Performs a lookup and returns the status code and the JSON body.
async fn lookup<S, B>(service: &S, uri: &str) -> (StatusCode, Value)
where
    S: Service<actix_http::Request, Response = ServiceResponse<B>, Error = actix_web::Error>,
    B: MessageBody,
{
    let req = test::TestRequest::get().uri(uri).to_request();
    let resp = test::call_service(service, req).await;
    let status = resp.status();
    let body = test::read_body(resp).await;
    (status, serde_json::from_slice(&body).unwrap())
}

async fn assert_error_code(uri: &str, expected_code: &str) {
    let setup = setup().await;
    let (status, resp) = lookup(&setup.service, uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {resp}");
    assert_eq!(resp["error"]["code"], expected_code, "{uri}: {resp}");
}

#[actix_web::test]
async fn test_lookup_endpoint() {
    let setup = setup().await;
    let (status, resp) = lookup(&setup.service, "/geoip/lookup/city/214.78.120.1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        resp["database_build_epoch"],
        setup.app_data.current().build_epoch()
    );
    assert_eq!(
        resp["results"]["214.78.120.1"]["city"]["geoname_id"],
        5391811
    );
    assert_eq!(
        resp["results"]["214.78.120.1"]["city"]["names"]["en"],
        "San Diego"
    );
}

#[actix_web::test]
async fn test_lookup_sets_cache_control() {
    let setup = setup().await;
    let req = test::TestRequest::get()
        .uri("/geoip/lookup/city/214.78.120.1")
        .to_request();
    let resp = test::call_service(&setup.service, req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let cache_control = resp.headers().get(header::CACHE_CONTROL).unwrap();
    assert_eq!(cache_control, "public, max-age=3600");
}

#[actix_web::test]
async fn test_lookup_cache_control_max_age_is_configurable() {
    let setup = setup_with(common::CITY_VARIANT, 60).await;
    let req = test::TestRequest::get()
        .uri("/geoip/lookup/city/214.78.120.1")
        .to_request();
    let resp = test::call_service(&setup.service, req).await;
    assert_eq!(
        resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=60"
    );
}

#[actix_web::test]
async fn test_lookup_cache_control_can_be_disabled() {
    let setup = setup_with(common::CITY_VARIANT, 0).await;
    let req = test::TestRequest::get()
        .uri("/geoip/lookup/city/214.78.120.1")
        .to_request();
    let resp = test::call_service(&setup.service, req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get(header::CACHE_CONTROL).is_none());
}

#[actix_web::test]
async fn test_multiple_ips() {
    let setup = setup().await;
    let (status, resp) = lookup(
        &setup.service,
        "/geoip/lookup/city/214.78.120.1,214.78.120.2,4.2.2.4",
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(resp["results"].get("214.78.120.1").is_some());
    assert!(resp["results"].get("214.78.120.2").is_some());
    assert!(resp["results"].get("4.2.2.4").is_some());
}

#[actix_web::test]
async fn test_whitespace_around_ips_is_trimmed() {
    let setup = setup().await;
    let (status, resp) = lookup(
        &setup.service,
        "/geoip/lookup/city/%20214.78.120.1%20,%204.2.2.4",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{resp}");
    assert!(resp["results"].get("214.78.120.1").is_some());
    assert!(resp["results"].get("4.2.2.4").is_some());
}

#[actix_web::test]
async fn test_duplicate_ips_are_merged() {
    let setup = setup().await;
    let (status, resp) = lookup(
        &setup.service,
        "/geoip/lookup/city/214.78.120.1,214.78.120.1",
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp["results"].as_object().unwrap().len(), 1);
}

#[actix_web::test]
async fn test_results_follow_request_order() {
    let setup = setup().await;
    let ips = [
        "214.78.120.2",
        "10.0.0.1",
        "2001:218::1",
        "1.1.1.1",
        "::ffff:214.78.120.1",
        "89.160.20.112",
        "214.78.120.1",
        "4.2.2.4",
    ];
    let req = test::TestRequest::get()
        .uri(&format!("/geoip/lookup/city/{}", ips.join(",")))
        .to_request();
    let resp = test::call_service(&setup.service, req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );

    // The parsed JSON does not keep the order of the keys
    let body = test::read_body(resp).await;
    let body = std::str::from_utf8(&body).unwrap();
    let positions: Vec<usize> = ips
        .iter()
        .map(|ip| body.find(&format!("\"{ip}\":")).unwrap())
        .collect();

    assert!(positions.is_sorted(), "{positions:?}: {body}");
    assert!(
        body.starts_with("{\"results\":{\"214.78.120.2\":{"),
        "{body}"
    );
}

#[actix_web::test]
async fn test_non_existing_ip() {
    let setup = setup().await;
    let (status, resp) = lookup(&setup.service, "/geoip/lookup/city/1.1.1.1").await;

    assert_eq!(status, StatusCode::OK);
    assert!(resp["results"].get("1.1.1.1").unwrap().is_null());
}

#[actix_web::test]
async fn test_ipv6_lookup() {
    let setup = setup_variant("GeoIP2-Country-Test").await;
    let (status, resp) = lookup(&setup.service, "/geoip/lookup/country/2001:218::1").await;

    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["results"]["2001:218::1"]["country"]["iso_code"], "JP");
}

#[actix_web::test]
async fn test_ipv4_mapped_public_ip_is_allowed() {
    let setup = setup().await;
    let (status, resp) = lookup(&setup.service, "/geoip/lookup/city/::ffff:214.78.120.1").await;

    assert_eq!(status, StatusCode::OK, "{resp}");
    assert!(resp["results"].get("::ffff:214.78.120.1").is_some());
}

#[actix_web::test]
async fn test_special_ip() {
    let setup = setup().await;
    let (status, resp) = lookup(&setup.service, "/geoip/lookup/city/192.168.1.1").await;

    assert_eq!(status, StatusCode::OK, "{resp}");
    assert!(resp["results"].get("192.168.1.1").unwrap().is_null());
}

#[actix_web::test]
async fn test_special_ips_resolve_to_null() {
    let setup = setup().await;

    for ip in [
        "127.0.0.1",
        "10.0.0.1",
        "169.254.1.1",
        "100.64.0.1",
        "0.1.2.3",
        "240.0.0.1",
        "255.255.255.255",
        "224.0.0.1",
        "::1",
        "::",
        "fe80::1",
        "fc00::1",
        "ff02::1",
        "::ffff:192.168.1.1",
        "::ffff:127.0.0.1",
    ] {
        let (status, resp) = lookup(&setup.service, &format!("/geoip/lookup/city/{ip}")).await;

        assert_eq!(status, StatusCode::OK, "{ip}: {resp}");
        assert_eq!(resp["results"].as_object().unwrap().len(), 1, "{ip}");
        assert!(resp["results"].get(ip).unwrap().is_null(), "{ip}: {resp}");
    }
}

#[actix_web::test]
async fn test_special_ip_in_list_does_not_fail_the_request() {
    let setup = setup().await;
    let (status, resp) = lookup(
        &setup.service,
        "/geoip/lookup/city/214.78.120.1,10.0.0.1,::ffff:127.0.0.1",
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(
        resp["results"]["214.78.120.1"]["city"]["names"]["en"],
        "San Diego"
    );
    assert!(resp["results"].get("10.0.0.1").unwrap().is_null());
    assert!(resp["results"].get("::ffff:127.0.0.1").unwrap().is_null());
}

#[actix_web::test]
async fn test_invalid_ip_in_list_still_fails_the_request() {
    assert_error_code("/geoip/lookup/city/214.78.120.1,nope", "INVALID_IP").await;
}

#[actix_web::test]
async fn test_invalid_ip() {
    assert_error_code("/geoip/lookup/city/192.168.1.", "INVALID_IP").await;
}

#[actix_web::test]
async fn test_trailing_comma_is_invalid() {
    assert_error_code("/geoip/lookup/city/214.78.120.1,", "INVALID_IP").await;
}

#[actix_web::test]
async fn test_invalid_lookup_type() {
    assert_error_code("/geoip/lookup/nope/214.78.120.1", "INVALID_LOOKUP_TYPE").await;
}

#[actix_web::test]
async fn test_invalid_ip_is_reported_before_invalid_lookup_type() {
    assert_error_code("/geoip/lookup/nope/nope", "INVALID_IP").await;
}

#[actix_web::test]
async fn test_accepts_max_ips() {
    let setup = setup().await;
    let ip_addresses = (1..=50)
        .map(|i| format!("1.1.1.{i}"))
        .collect::<Vec<_>>()
        .join(",");

    let (status, resp) = lookup(
        &setup.service,
        &format!("/geoip/lookup/city/{ip_addresses}"),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp["results"].as_object().unwrap().len(), 50);
}

#[actix_web::test]
async fn test_rejects_too_many_ips() {
    let ip_addresses = (1..=51)
        .map(|i| format!("1.1.1.{i}"))
        .collect::<Vec<_>>()
        .join(",");

    assert_error_code(
        &format!("/geoip/lookup/city/{ip_addresses}"),
        "TOO_MANY_IPS",
    )
    .await;
}

#[actix_web::test]
async fn test_rejects_too_many_ips_even_if_invalid() {
    let ip_addresses = vec!["x"; 1000].join(",");

    assert_error_code(
        &format!("/geoip/lookup/city/{ip_addresses}"),
        "TOO_MANY_IPS",
    )
    .await;
}

/// (variant, lookup_type, ip, JSON pointer into the result, expected value)
const LOOKUP_TYPE_CASES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "GeoIP2-Anonymous-IP-Test",
        "anonymous_ip",
        "81.2.69.1",
        "/is_tor_exit_node",
        "true",
    ),
    (
        "GeoLite2-ASN-Test",
        "asn",
        "1.128.0.1",
        "/autonomous_system_number",
        "1221",
    ),
    (
        "GeoIP2-City-Test",
        "city",
        "214.78.120.1",
        "/city/names/en",
        "\"San Diego\"",
    ),
    (
        "GeoIP2-Connection-Type-Test",
        "connection_type",
        "1.0.1.1",
        "/connection_type",
        "\"Cellular\"",
    ),
    (
        "GeoIP2-Country-Test",
        "country",
        "2001:218::1",
        "/country/iso_code",
        "\"JP\"",
    ),
    (
        "GeoIP2-DensityIncome-Test",
        "density_income",
        "5.83.124.1",
        "/average_income",
        "32323",
    ),
    (
        "GeoIP2-Enterprise-Test",
        "enterprise",
        "74.209.24.1",
        "/city/names/en",
        "\"Chatham\"",
    ),
    (
        "GeoIP2-ISP-Test",
        "isp",
        "4.0.0.1",
        "/isp",
        "\"Level 3 Communications\"",
    ),
];

#[actix_web::test]
async fn test_all_lookup_types() {
    for &(variant, lookup_type, ip, pointer, expected) in LOOKUP_TYPE_CASES {
        let setup = setup_variant(variant).await;
        let (status, resp) =
            lookup(&setup.service, &format!("/geoip/lookup/{lookup_type}/{ip}")).await;

        assert_eq!(status, StatusCode::OK, "{lookup_type}: {resp}");
        let result = &resp["results"][ip];
        let expected: Value = serde_json::from_str(expected).unwrap();
        assert_eq!(
            result.pointer(pointer),
            Some(&expected),
            "{lookup_type}: {result}"
        );
    }
}

#[actix_web::test]
async fn test_lookup_type_not_in_db_returns_null() {
    let setup = setup().await;
    let (status, resp) = lookup(&setup.service, "/geoip/lookup/isp/214.78.120.1").await;

    assert_eq!(status, StatusCode::OK);
    assert!(resp["results"]["214.78.120.1"].is_null(), "{resp}");
}

#[actix_web::test]
async fn test_raw_lookup_on_a_city_database() {
    let setup = setup().await;
    let ips = "214.78.120.1,89.160.20.112,2001:218::1,1.1.1.1,10.0.0.1";
    let (status, raw) = lookup(&setup.service, &format!("/geoip/lookup/raw/{ips}")).await;
    let (_, city) = lookup(&setup.service, &format!("/geoip/lookup/city/{ips}")).await;

    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(raw, city);
    assert_eq!(
        raw["results"]["214.78.120.1"]["city"]["names"]["en"],
        "San Diego"
    );
    assert_eq!(raw["results"]["2001:218::1"]["country"]["iso_code"], "JP");
    assert!(raw["results"]["1.1.1.1"].is_null(), "{raw}");
    assert!(raw["results"]["10.0.0.1"].is_null(), "{raw}");
}

/// A database with another record layout than GeoIP2
#[actix_web::test]
async fn test_raw_lookup_on_the_decoder_database() {
    const RECORD: &str = r#"{"array":[1,2,3],"boolean":true,"bytes":[0,0,0,42],"double":42.123456,"float":1.1,"int32":-268435456,"map":{"mapX":{"arrayX":[7,8,9],"utf8_stringX":"hello"}},"uint128":1329227995784915872903807060280344576,"uint16":100,"uint32":268435456,"uint64":1152921504606846976,"utf8_string":"unicode! ☯ - ♫"}"#;

    let setup = setup_variant("MaxMind-DB-test-decoder").await;
    let req = test::TestRequest::get()
        .uri("/geoip/lookup/raw/1.1.1.1,10.0.0.1,9.9.9.9,1.1.1.1,1000::1234:1")
        .to_request();
    let resp = test::call_service(&setup.service, req).await;

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    assert_eq!(
        resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=3600"
    );

    let body = test::read_body(resp).await;

    assert_eq!(
        std::str::from_utf8(&body).unwrap(),
        format!(
            r#"{{"results":{{"1.1.1.1":{RECORD},"10.0.0.1":null,"9.9.9.9":null,"1000::1234:1":{RECORD}}},"database_build_epoch":{}}}"#,
            setup.app_data.current().build_epoch()
        )
    );

    // The typed lookups find none of their fields in this database
    let (status, resp) = lookup(&setup.service, "/geoip/lookup/city/1.1.1.1").await;

    assert_eq!(status, StatusCode::OK, "{resp}");
    assert!(resp["results"]["1.1.1.1"].is_null(), "{resp}");
}

#[actix_web::test]
async fn test_raw_lookup_errors() {
    assert_error_code("/geoip/lookup/raw/nope", "INVALID_IP").await;
    assert_error_code("/geoip/lookup/Raw/1.1.1.1", "INVALID_LOOKUP_TYPE").await;
}
