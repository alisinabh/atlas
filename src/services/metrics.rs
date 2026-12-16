use crate::database::Database;
use crate::metrics::{CONTENT_TYPE, Metrics};

use actix_web::{HttpResponse, Responder, get, web};

/// The metrics in the text format of Prometheus. Served on `METRICS_PORT`, not on the port of
/// the API, so it is not part of the OpenAPI document.
#[get("/metrics")]
pub async fn handle(database: web::Data<Database>, metrics: web::Data<Metrics>) -> impl Responder {
    HttpResponse::Ok()
        .content_type(CONTENT_TYPE)
        .body(metrics.render(&database))
}
