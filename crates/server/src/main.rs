use std::process::ExitCode;

use ferrisql_server::AppConfig;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ferrisql-server: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let config = AppConfig::from_env()?;

    let listener = tokio::net::TcpListener::bind(config.server_addr).await?;

    axum::serve(listener, ferrisql_server::app().into_make_service()).await?;
    Ok(())
}
