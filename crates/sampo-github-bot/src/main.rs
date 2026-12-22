mod changeset;
mod config;
mod error;
mod github_app;
#[cfg(test)]
mod github_tests;
#[cfg(test)]
mod instance_tests;
#[cfg(test)]
#[path = "../../sampo-core/tests/common/stand_in.rs"]
mod stand_in;
mod webhook;

use crate::error::Result;
use std::net::SocketAddr;
use std::process::ExitCode;
use tracing::{error, info};

#[tokio::main]
async fn main() -> ExitCode {
    // Logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sampo_github_bot=debug".into()),
        )
        .init();

    match serve().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(cause) => {
            error!("the bot cannot run: {cause}");
            ExitCode::FAILURE
        }
    }
}

async fn serve() -> Result<()> {
    let webhooks =
        config::webhooks(&|name| std::env::var(name).ok().filter(|value| !value.is_empty()))?;
    for webhook in &webhooks {
        info!("serving {} on {}", webhook.forge(), webhook.path());
    }
    let app = webhook::router(webhooks);

    let addr: SocketAddr = std::env::var("ADDR")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            let port = std::env::var("PORT")
                .ok()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(3000);
            SocketAddr::from(([0, 0, 0, 0], port))
        });

    info!("listening on http://{}", addr);
    axum::serve(
        tokio::net::TcpListener::bind(addr).await?,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}
