use std::future;
use std::io::{Error, ErrorKind, Result};
use std::sync::Arc;

use atlas_rs::api_docs;
use atlas_rs::config::Config;
use atlas_rs::metrics::Metrics;
use atlas_rs::services::lookup::LookupSettings;
use atlas_rs::source::Source;
use futures_util::future::Either;
use tokio::io::AsyncWriteExt;

const SPEC_FILENAME: &str = "openapi-spec.json";

#[actix_web::main]
async fn main() -> Result<()> {
    let subcommand = std::env::args().nth(1);

    match subcommand.as_deref() {
        Some("server") | None => {
            let config = load_config()?;

            // Load or initialize the database
            let database = atlas_rs::init_db(
                &config.db_path,
                Source::from(config.provider),
                config.db_remove_old_versions,
            )
            .await
            .map_err(|reason| {
                Error::other(format!("Failed to load/initialize database: {reason}"))
            })?;

            let metrics = config.metrics_port.map(|_| Arc::new(Metrics::default()));

            let metrics_server = match (config.metrics_port, &metrics) {
                (Some(port), Some(metrics)) => {
                    println!("Serving metrics on {}:{port}/metrics", config.host);

                    Either::Left(atlas_rs::start_metrics_server(
                        database.clone(),
                        metrics.clone(),
                        &config.host,
                        port,
                    ))
                }
                _ => Either::Right(future::pending()),
            };

            tokio::select! {
                // Start Database Updater Daemon
                _ = atlas_rs::start_db_refresher(
                    database.clone(),
                    config.update_interval,
                    metrics.clone(),
                ) => {}
                // Start Metrics Server, if metrics are enabled
                _ = metrics_server => {}
                // Start Server
                _ = atlas_rs::start_server(
                    database,
                    &config.host,
                    config.port,
                    config.swagger_ui_enabled,
                    LookupSettings {
                        cache_max_age: config.lookup_cache_max_age,
                        metrics,
                    },
                ) => {}
            }

            Ok(())
        }
        Some("init") => {
            let config = load_config()?;

            atlas_rs::init_db(
                &config.db_path,
                Source::from(config.provider),
                config.db_remove_old_versions,
            )
            .await
            .map_err(|reason| Error::other(format!("Failed to initialize database: {reason}")))?;

            println!("Database initiation was successful");

            Ok(())
        }
        Some("spec") => {
            let api_doc = api_docs::api_doc();
            let json_api_doc = api_doc.to_json().expect("Failed to generate API spec");

            let mut file = tokio::fs::File::create(SPEC_FILENAME)
                .await
                .expect("Could not create spec file");

            file.write_all(json_api_doc.as_bytes())
                .await
                .expect("Could not write to file");

            println!("Generated {SPEC_FILENAME}");

            Ok(())
        }
        Some(command) => Err(Error::new(
            ErrorKind::InvalidInput,
            format!("Invalid command: {command}"),
        )),
    }
}

fn load_config() -> Result<Config> {
    Config::from_env().map_err(|reason| Error::new(ErrorKind::InvalidInput, reason))
}
