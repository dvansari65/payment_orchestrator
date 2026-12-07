mod test_app;
mod fixtures;

pub use test_app::TestApp;
pub use fixtures::*;
use std::sync::Once;

static TRACING: Once = Once::new();

pub fn init_tracing() {
    TRACING.call_once(|| {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "api=debug,persistence=debug".into()),
            )
            .with_test_writer()
            .init();
    });
}