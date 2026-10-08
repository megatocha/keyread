//! Health and metrics HTTP endpoints (for Docker HEALTHCHECK / monitoring).

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use tracing::{error, info};

use crate::state::Metrics;
use crate::storage::Storage;

/// What the health server needs. Deliberately smaller than [`AppState`]:
/// the endpoints must already serve while the engine is still building
/// and Telegram is still down.
#[derive(Clone)]
pub struct HealthDeps {
    pub storage: Storage,
    pub metrics: Arc<Metrics>,
}

pub fn router(state: HealthDeps) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .with_state(state)
}

async fn healthz(State(state): State<HealthDeps>) -> (StatusCode, Json<serde_json::Value>) {
    let db_ok = state.storage.ping().await;
    let status = if db_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(serde_json::json!({
            "status": if db_ok { "ok" } else { "degraded" },
            "version": env!("CARGO_PKG_VERSION"),
        })),
    )
}

async fn metrics(State(state): State<HealthDeps>) -> String {
    state.metrics.render()
}

/// Serve health endpoints until the process is asked to shut down.
pub async fn serve(
    state: HealthDeps,
    port: u16,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let app = router(state);
    match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
        Ok(listener) => {
            info!(port, "health server listening");
            if let Err(e) = axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await
            {
                error!(error = %e, "health server failed");
            } else {
                info!("health server stopped");
            }
        }
        Err(e) => error!(error = %e, port, "cannot bind health server"),
    }
}
