use axum::{Router, routing::get};

mod config;
mod db;
mod routes;

pub use config::{AppConfig, ConfigError, DatabaseConfig};
pub use db::connect_options;

use routes::{live, version};

pub fn app() -> Router {
    Router::new()
        .route("/hello", get(handler))
        .route("/health/live", get(live))
        .route("/version", get(version))
}

async fn handler() -> &'static str {
    "Hello"
}
