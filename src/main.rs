use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::Parser;
use shelter::config::Config;
use shelter::server::Server;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tracing::level_filters::LevelFilter;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// The configuration file
    #[arg(
        short,
        long,
        value_name = "FILE",
        default_value = "/etc/shelter/config.toml"
    )]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env_lossy();
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(io::stderr().is_terminal())
        .init();

    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("{}", describe(&err));
            ExitCode::FAILURE
        }
    }
}

/// Joins an error and its causes into one line, leaving out a cause that
/// the message before it already ends with.
fn describe(err: &anyhow::Error) -> String {
    let mut description = String::new();
    for cause in err.chain().map(ToString::to_string) {
        if description.is_empty() {
            description = cause;
        } else if !description.ends_with(&cause) {
            description = format!("{description}: {cause}");
        }
    }
    description
}

async fn run(args: &Args) -> Result<()> {
    let config = Config::load(&args.config)?;
    let server = Server::start(&config).await?;

    let managed = server.managed();
    let mut hangup = signal(SignalKind::hangup()).context("handling SIGHUP")?;
    tokio::spawn(async move {
        while hangup.recv().await.is_some() {
            match managed.reload().await {
                Ok(robots) => info!(robots, "reloaded the managed principals"),
                Err(err) => error!(
                    "kept the managed principals as they were: {}",
                    describe(&err)
                ),
            }
        }
    });

    let (shutdown, shutdown_now) = stop_signals()?;
    server.run(shutdown, shutdown_now).await
}

/// Handles `SIGINT` and `SIGTERM`. Of the two futures it returns, the first
/// completes at the first of these signals and the second at the next one.
fn stop_signals() -> Result<(impl Future<Output = ()>, impl Future<Output = ()>)> {
    let mut interrupt = signal(SignalKind::interrupt()).context("handling SIGINT")?;
    let mut terminate = signal(SignalKind::terminate()).context("handling SIGTERM")?;
    let (first, first_signal) = oneshot::channel();
    let (second, second_signal) = oneshot::channel();
    tokio::spawn(async move {
        for sender in [first, second] {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }
            sender.send(()).ok();
        }
    });
    Ok((
        async move {
            first_signal.await.ok();
        },
        async move {
            second_signal.await.ok();
        },
    ))
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    #[test]
    fn describes_an_error_with_its_causes() {
        let err = anyhow!("refused").context("connecting").context("starting");
        assert_eq!(describe(&err), "starting: connecting: refused");
    }

    #[test]
    fn leaves_out_a_cause_its_parent_already_quotes() {
        let err = sqlx::Error::Io(io::Error::other("refused"));
        assert_eq!(
            describe(&anyhow::Error::new(err).context("connecting")),
            "connecting: error communicating with database: refused"
        );
    }
}
