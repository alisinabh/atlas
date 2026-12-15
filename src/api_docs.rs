use crate::models::{HealthCheckModel, LookupResponseModel, LookupResult};
use crate::services;
use serde_json::json;
use std::borrow::Cow;
use utoipa::openapi::{
    Array, ObjectBuilder,
    schema::{AdditionalProperties, SchemaType, Type},
};
use utoipa::{OpenApi, PartialSchema};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Atlas GeoIP",
        description = "Atlas GeoIP Service API Documentation [Github Repo](https://github.com/alisinabh/atlas-rs)"
    ),
    paths(services::healthcheck::handle, services::lookup::handle),
    components(schemas(LookupResponseModel, LookupResult, HealthCheckModel)),
    tags(
        (name = "GeoIP", description = "IP GeoLocation Endpoints"),
        (name = "Health", description = "Healthcheck Endpoints")
    )
)]
struct ApiDoc;

pub fn api_doc() -> utoipa::openapi::OpenApi {
    ApiDoc::openapi()
}

// API Documentation for structs

impl PartialSchema for HealthCheckModel {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .examples(["Ok"])
            .into()
    }
}

impl utoipa::ToSchema for HealthCheckModel {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("HealthCheckModel")
    }
}

impl PartialSchema for LookupResult {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        utoipa::openapi::ObjectBuilder::new()
            .additional_properties(Some(AdditionalProperties::RefOr(
                utoipa::openapi::RefOr::T(LookupResult::any_of_lookup_schema()),
            )))
            .into()
    }
}

impl utoipa::ToSchema for LookupResult {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("LookupResult")
    }
}

impl LookupResult {
    fn localized_string() -> ObjectBuilder {
        ObjectBuilder::new()
            .schema_type(Type::Object)
            .title(Some("LocalizedString"))
            .additional_properties(Some(AdditionalProperties::RefOr(
                utoipa::openapi::RefOr::T(utoipa::openapi::Schema::Object(
                    ObjectBuilder::new().schema_type(Type::String).into(),
                )),
            )))
    }

    fn geoname_id() -> ObjectBuilder {
        ObjectBuilder::new()
            .schema_type(Type::Integer)
            .examples([serde_json::Value::Number(1234.into())])
    }

    fn any_of_lookup_schema() -> utoipa::openapi::Schema {
        // Any of them: no schema has required fields, so a result matches several of them
        let builder = utoipa::openapi::schema::AnyOfBuilder::new()
            .item(LookupResult::city_schema())
            .item(LookupResult::enterprise_schema())
            .item(LookupResult::anonymous_ip_schema())
            .item(LookupResult::asn_schema())
            .item(LookupResult::connection_type_schema())
            .item(LookupResult::country_schema())
            .item(LookupResult::density_income_schema())
            .item(LookupResult::isp_schema())
<<<<<<< 2c7a1dd
            .item(LookupResult::ip2location_schema())
            .item(LookupResult::ip2proxy_schema())
=======
>>>>>>> origin/main
            .item(LookupResult::raw_schema());

        utoipa::openapi::Schema::AnyOf(builder.into())
    }

    fn anonymous_ip_schema() -> ObjectBuilder {
        let mut obj = ObjectBuilder::new()
            .schema_type(Type::Object)
            .title(Some("AnonymousIpLookupResult"));

        const BOOLEAN_FIELDS: &[&str] = &[
            "is_anonymous",
            "is_anonymous_vpn",
            "is_hosting_provider",
            "is_public_proxy",
            "is_residential_proxy",
            "is_tor_exit_node",
        ];

        for key in BOOLEAN_FIELDS {
            obj = obj.property(
                key.to_owned(),
                ObjectBuilder::new()
                    .schema_type(Type::Boolean)
                    .examples([serde_json::Value::Bool(false)]),
            )
        }

        obj
    }

    fn asn_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .title(Some("AsnLookupResult"))
            .schema_type(Type::Object)
            .property(
                "autonomous_system_number",
                ObjectBuilder::new()
                    .schema_type(Type::Integer)
                    .examples([serde_json::json!(13335)]),
            )
            .property(
                "autonomous_system_organization",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .examples(["Cloudflare"]),
            )
    }

    fn connection_type_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .title(Some("ConnectionTypeLookupResult"))
            .schema_type(Type::Object)
            .property(
                "connection_type",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .examples(["LTE"]),
            )
    }

    fn country_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .title(Some("CountryLookupResult"))
            .schema_type(Type::Object)
            .property(
                "continent",
                ObjectBuilder::new()
                    .property(
                        "code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["NA"]),
                    )
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "North America"})]),
                    ),
            )
            .property(
                "country",
                ObjectBuilder::new()
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    ),
            )
            .property(
                "registered_country",
                ObjectBuilder::new()
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    ),
            )
            .property(
                "represented_country",
                ObjectBuilder::new()
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    )
                    .property("type", ObjectBuilder::new().schema_type(Type::String)),
            )
            .property(
                "traits",
                ObjectBuilder::new()
                    .property(
                        "is_anonymous_proxy",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "is_anycast",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "is_satellite_provider",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    ),
            )
    }

    fn city_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .title(Some("CityLookupResult"))
            .schema_type(Type::Object)
            .property(
                "city",
                ObjectBuilder::new()
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "names",
                        Self::localized_string().examples([serde_json::json!({"en": "San Diego"})]),
                    ),
            )
            .property(
                "continent",
                ObjectBuilder::new()
                    .property(
                        "code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["NA"]),
                    )
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "North America"})]),
                    ),
            )
            .property(
                "country",
                ObjectBuilder::new()
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    ),
            )
            .property(
                "location",
                ObjectBuilder::new()
                    .property(
                        "accuracy_radius",
                        ObjectBuilder::new()
                            .schema_type(Type::Integer)
                            .examples([200]),
                    )
                    .property(
                        "latitude",
                        ObjectBuilder::new()
                            .schema_type(Type::Number)
                            .examples([(30.0406)]),
                    )
                    .property(
                        "longitude",
                        ObjectBuilder::new()
                            .schema_type(Type::Number)
                            .examples([(-80.26)]),
                    )
                    .property(
                        "metro_code",
                        ObjectBuilder::new()
                            .schema_type(Type::Integer)
                            .examples([518]),
                    )
                    .property(
                        "time_zone",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["America/New_York"]),
                    ),
            )
            .property(
                "postal",
                ObjectBuilder::new().property(
                    "code",
                    ObjectBuilder::new()
                        .schema_type(Type::String)
                        .examples(["27127"]),
                ),
            )
            .property(
                "registered_country",
                ObjectBuilder::new()
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    ),
            )
            .property(
                "represented_country",
                ObjectBuilder::new()
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    )
                    .property("type", ObjectBuilder::new().schema_type(Type::String)),
            )
            .property(
                "subdivisions",
                Array::new(
                    ObjectBuilder::new()
                        .property("geoname_id", Self::geoname_id())
                        .property(
                            "iso_code",
                            ObjectBuilder::new()
                                .schema_type(Type::String)
                                .examples(["NC"]),
                        )
                        .property(
                            "names",
                            Self::localized_string()
                                .examples([serde_json::json!({"en": "North Carolina"})]),
                        ),
                ),
            )
            .property(
                "traits",
                ObjectBuilder::new()
                    .property(
                        "is_anonymous_proxy",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "is_anycast",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "is_satellite_provider",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    ),
            )
    }

    fn enterprise_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .title(Some("EnterpriseLookupResult"))
            .schema_type(Type::Object)
            .property(
                "city",
                ObjectBuilder::new()
                    .property(
                        "confidence",
                        ObjectBuilder::new().schema_type(Type::Integer),
                    )
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "names",
                        Self::localized_string().examples([serde_json::json!({"en": "San Diego"})]),
                    ),
            )
            .property(
                "continent",
                ObjectBuilder::new()
                    .property(
                        "code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["NA"]),
                    )
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "North America"})]),
                    ),
            )
            .property(
                "country",
                ObjectBuilder::new()
                    .property(
                        "confidence",
                        ObjectBuilder::new().schema_type(Type::Integer),
                    )
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    ),
            )
            .property(
                "location",
                ObjectBuilder::new()
                    .property(
                        "accuracy_radius",
                        ObjectBuilder::new()
                            .schema_type(Type::Integer)
                            .examples([200]),
                    )
                    .property(
                        "latitude",
                        ObjectBuilder::new()
                            .schema_type(Type::Number)
                            .examples([(30.0406)]),
                    )
                    .property(
                        "longitude",
                        ObjectBuilder::new()
                            .schema_type(Type::Number)
                            .examples([(-80.26)]),
                    )
                    .property(
                        "metro_code",
                        ObjectBuilder::new()
                            .schema_type(Type::Integer)
                            .examples([518]),
                    )
                    .property(
                        "time_zone",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["America/New_York"]),
                    ),
            )
            .property(
                "postal",
                ObjectBuilder::new()
                    .property(
                        "confidence",
                        ObjectBuilder::new().schema_type(Type::Integer),
                    )
                    .property(
                        "code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["27127"]),
                    ),
            )
            .property(
                "registered_country",
                ObjectBuilder::new()
                    .property(
                        "confidence",
                        ObjectBuilder::new().schema_type(Type::Integer),
                    )
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    ),
            )
            .property(
                "represented_country",
                ObjectBuilder::new()
                    .property(
                        "confidence",
                        ObjectBuilder::new().schema_type(Type::Integer),
                    )
                    .property("geoname_id", Self::geoname_id())
                    .property(
                        "is_in_european_union",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "iso_code",
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .examples(["US"]),
                    )
                    .property(
                        "names",
                        Self::localized_string()
                            .examples([serde_json::json!({"en": "United States"})]),
                    )
                    .property("type", ObjectBuilder::new().schema_type(Type::String)),
            )
            .property(
                "subdivisions",
                Array::new(
                    ObjectBuilder::new()
                        .property(
                            "confidence",
                            ObjectBuilder::new().schema_type(Type::Integer),
                        )
                        .property("geoname_id", Self::geoname_id())
                        .property(
                            "iso_code",
                            ObjectBuilder::new()
                                .schema_type(Type::String)
                                .examples(["NC"]),
                        )
                        .property(
                            "names",
                            Self::localized_string()
                                .examples([serde_json::json!({"en": "North Carolina"})]),
                        ),
                ),
            )
            .property(
                "traits",
                ObjectBuilder::new()
                    .property(
                        "is_anonymous_proxy",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "is_anycast",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    )
                    .property(
                        "is_satellite_provider",
                        ObjectBuilder::new().schema_type(Type::Boolean),
                    ),
            )
    }

    fn density_income_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .schema_type(Type::Object)
            .title(Some("DenityIncomeLookupResult"))
            .property(
                "average_income",
                ObjectBuilder::new().schema_type(Type::Integer),
            )
            .property(
                "population_density",
                ObjectBuilder::new().schema_type(Type::Integer),
            )
    }

    fn isp_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .schema_type(Type::Object)
            .title(Some("IspLookupResult"))
            .property(
                "autonomous_system_number",
                ObjectBuilder::new()
                    .schema_type(Type::Integer)
                    .examples([serde_json::json!(13335)]),
            )
            .property(
                "autonomous_system_organization",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .examples(["Cloudflare"]),
            )
            .property(
                "isp",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .examples([json!("Rogers")]),
            )
            .property(
                "mobile_country_code",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .examples([json!("+98")]),
            )
            .property(
                "mobile_network_code",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .examples([json!("C101")]),
            )
            .property(
                "organization",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .examples([json!("ACME")]),
            )
    }

<<<<<<< 2c7a1dd
    fn text(example: &str) -> ObjectBuilder {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .examples([example])
    }

    /// The fields of IP2Location's BIN packages `DB1` to `DB26`
    fn ip2location_schema() -> ObjectBuilder {
        const TEXT_FIELDS: &[(&str, &str)] = &[
            ("country_code", "US"),
            ("country_name", "United States of America"),
            ("region_name", "California"),
            ("city_name", "Mountain View"),
            ("isp", "Google LLC"),
            ("domain", "google.com"),
            ("zip_code", "94043"),
            ("time_zone", "-07:00"),
            ("net_speed", "T1"),
            ("idd_code", "1"),
            ("area_code", "650"),
            ("weather_station_code", "USCA0746"),
            ("weather_station_name", "Mountain View"),
            ("mcc", "310"),
            ("mnc", "004"),
            ("mobile_brand", "Verizon"),
            ("usage_type", "DCH"),
            ("address_type", "A"),
            ("category", "IAB19-11"),
            ("district", "Santa Clara County"),
            ("asn", "15169"),
            ("as", "Google LLC"),
            ("as_domain", "google.com"),
            ("as_usage_type", "DCH"),
            ("as_cidr", "8.8.8.0/24"),
        ];

        let mut obj = ObjectBuilder::new()
            .schema_type(Type::Object)
            .title(Some("Ip2LocationLookupResult"))
            .description(Some(
                "The record of an IP2Location database in BIN format. It has the fields of the \
                 package of the database, a `DB1` database only the country. Values are returned \
                 as they are stored: text without data is `-`, and `latitude` and `longitude` \
                 without data are `0.0`.",
            ));

        for (key, example) in TEXT_FIELDS {
            obj = obj.property(*key, Self::text(example));
        }

        obj.property(
            "latitude",
            ObjectBuilder::new()
                .schema_type(Type::Number)
                .examples([37.40599]),
        )
        .property(
            "longitude",
            ObjectBuilder::new()
                .schema_type(Type::Number)
                .examples([-122.078514]),
        )
        .property(
            "elevation",
            ObjectBuilder::new()
                .schema_type(SchemaType::from_iter([Type::Number, Type::Null]))
                .description(Some(
                    "In meters. `null` if the database stores no number for it.",
                ))
                .examples([32.0]),
        )
    }

    /// The fields of IP2Location's BIN packages `PX1` to `PX12`
    fn ip2proxy_schema() -> ObjectBuilder {
        const TEXT_FIELDS: &[(&str, &str)] = &[
            ("country_code", "US"),
            ("country_name", "United States of America"),
            ("region_name", "California"),
            ("city_name", "Mountain View"),
            ("isp", "Google LLC"),
            ("proxy_type", "DCH"),
            ("domain", "google.com"),
            ("usage_type", "DCH"),
            ("asn", "15169"),
            ("as", "Google LLC"),
            ("last_seen", "3"),
            ("threat", "-"),
            ("provider", "-"),
            ("fraud_score", "0"),
        ];

        let mut obj = ObjectBuilder::new()
            .schema_type(Type::Object)
            .title(Some("Ip2ProxyLookupResult"))
            .description(Some(
                "The record of an IP2Proxy database in BIN format. It has the fields of the \
                 package of the database, a `PX1` database only the country and `is_proxy`. \
                 Values are returned as they are stored, so text without data is `-`. `is_proxy` \
                 is the one field that is not stored.",
            ));

        for (key, example) in TEXT_FIELDS {
            obj = obj.property(*key, Self::text(example));
        }

        obj.property(
            "is_proxy",
            ObjectBuilder::new()
                .schema_type(Type::Integer)
                .enum_values(Some([0, 1, 2]))
                .description(Some(
                    "Not stored, but derived the way IP2Proxy's own libraries do it: `0` if \
                     the country code or the proxy type is `-`, `2` if the proxy type is `DCH` \
                     (data center), `SES` (search engine robot) or `AIC` (AI crawler), and `1` \
                     for any other proxy.",
                ))
                .examples([2]),
        )
    }

=======
>>>>>>> origin/main
    /// Without a type, because a record need not be an object
    fn raw_schema() -> ObjectBuilder {
        ObjectBuilder::new()
            .schema_type(SchemaType::AnyValue)
            .title(Some("RawLookupResult"))
            .description(Some(
                "The record as it is stored in the database. Its fields depend on the database. \
                 The format also allows a record that is not an object, it is returned as it is.",
            ))
            .additional_properties(Some(AdditionalProperties::FreeForm(true)))
    }
}
