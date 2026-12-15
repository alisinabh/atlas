pub mod api_docs;
pub mod config;
pub mod database;
pub mod db_refresher;
pub mod download_utils;
pub mod engine;
pub mod metrics;
pub mod models;
pub mod network_utils;
pub mod services;
pub mod source;

use std::error::Error;
use std::sync::Arc;

use actix_web::{App, HttpServer, web};
use database::Database;
use metrics::Metrics;
use services::lookup::LookupSettings;
use source::Source;
use utoipa_swagger_ui::SwaggerUi;

pub type BoxError = Box<dyn Error + Send + Sync>;

pub async fn init_db(
    db_path: &str,
    source: Source,
    remove_old_versions: bool,
) -> Result<web::Data<Database>, BoxError> {
    let database = Database::init(source, db_path, remove_old_versions).await?;

    Ok(web::Data::new(database))
}

pub async fn start_db_refresher(
    database: web::Data<Database>,
    update_interval: u64,
    metrics: Option<Arc<Metrics>>,
) {
    db_refresher::start_db_update_daemon(database, update_interval, metrics).await;
}

/// Registers all routes. `Database` and `LookupSettings` app data must be added separately.
pub fn configure_app(swagger_ui_enabled: bool) -> impl FnOnce(&mut web::ServiceConfig) {
    move |cfg| {
        cfg.service(services::lookup::handle)
            .service(services::healthcheck::handle);

        if swagger_ui_enabled {
            cfg.service(
                SwaggerUi::new("/swagger-ui/{_:.*}")
                    .url("/api-docs/openapi.json", api_docs::api_doc()),
            )
            .service(web::redirect("/swagger-ui", "/swagger-ui/"));
        }
    }
}

pub async fn start_server(
    database: web::Data<Database>,
    host: &str,
    port: u16,
    swagger_ui_enabled: bool,
    lookup_settings: LookupSettings,
) {
    // Start HTTP Server
    HttpServer::new(move || {
        App::new()
            .app_data(database.clone())
            .app_data(web::Data::new(lookup_settings.clone()))
            .configure(configure_app(swagger_ui_enabled))
    })
    .bind((host, port))
    .expect("Cannot bind to specified host and port")
    .run()
    .await
    .expect("HTTP Server crashed");
}

/// Serves `/metrics` on a port of its own, with one worker: a scrape does not wait for the
/// workers of the lookups, and the metrics are not on the port of the API.
pub async fn start_metrics_server(
    database: web::Data<Database>,
    metrics: Arc<Metrics>,
    host: &str,
    port: u16,
) {
    let metrics = web::Data::from(metrics);

    HttpServer::new(move || {
        App::new()
            .app_data(database.clone())
            .app_data(metrics.clone())
            .service(services::metrics::handle)
    })
    .workers(1)
    .bind((host, port))
    .expect("Cannot bind to specified host and metrics port")
    .run()
    .await
    .expect("Metrics server crashed");
}
