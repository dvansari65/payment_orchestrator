use axum::{
    Router,
    routing::{get, post},
};

use crate::{payments::handlers, state::AppState};

// Mounted at /api/v1/payments in router.rs, so paths here are relative:
// "/" is /api/v1/payments, "/{id}" is /api/v1/payments/{id}.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/",
            get(handlers::get_payment_list).post(handlers::create_payment),
        )
        .route("/{id}", get(handlers::get_payment))
        .route("/{id}/refund", post(handlers::create_refund))
        .route(
            "/{id}/cancel",
            post(handlers::cancel_payment_handler),
        )
        .route("/lists", post(handlers::get_payment_list))
        .route("/{id}/capture", get(handlers::get_authorized_payment))
}
