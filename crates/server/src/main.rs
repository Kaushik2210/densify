//! `densify-server`: configured by environment variables, see `Config`.

use anyhow::Context;
use densify_server::Config;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .init();
    let cfg = Config::from_env()?;
    let listener = TcpListener::bind(cfg.bind)
        .await
        .with_context(|| format!("can't listen on {}", cfg.bind))?;
    densify_server::start(cfg, listener)
        .await?
        .run_until(shutdown_signal())
        .await
}

/// Ctrl-C, or SIGTERM from a container runtime.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
}
