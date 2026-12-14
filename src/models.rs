use utoipa::ToSchema;

// These only carry the OpenAPI schemas of `api_docs`, the lookup response is written by
// `services::lookup::response_body`

pub struct LookupResult;

#[derive(ToSchema)]
pub struct LookupResponseModel {
    pub results: LookupResult,
    pub database_build_epoch: u64,
}

pub struct HealthCheckModel;
