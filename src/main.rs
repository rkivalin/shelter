use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use shelter::config::Config;
use shelter::server::Server;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tracing::level_filters::LevelFilter;
use tracing::{Subscriber, error, info};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, Layer};

#[derive(Parser)]
#[command(version = shelter::VERSION, about)]
struct Args {
    /// The configuration file
    #[arg(
        short,
        long,
        global = true,
        value_name = "FILE",
        default_value = "/etc/shelter/config.toml"
    )]
    config: PathBuf,

    /// The format of the log on standard error
    #[arg(
        long,
        global = true,
        value_name = "FORMAT",
        env = "SHELTER_LOG_FORMAT",
        value_enum,
        default_value_t
    )]
    log_format: LogFormat,

    /// Without one, shelter starts the server.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Check the configuration as a start does, and exit
    ///
    /// Reads the configuration file and the files that it names, and connects
    /// to nothing: whether the database and the object store answer shows at a
    /// start only. Exits with 0 if a start would take the configuration, and
    /// else logs the error that a start would and exits with 1.
    ConfigCheck,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum LogFormat {
    /// Lines for people to read
    #[default]
    Text,
    /// A JSON object on a line of its own for each event, with the fields of
    /// its request under `span`
    Json,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env_lossy();
    tracing_subscriber::registry()
        .with(filter)
        .with(log(args.log_format, io::stderr, io::stderr().is_terminal()))
        .init();

    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("{}", describe(&err));
            ExitCode::FAILURE
        }
    }
}

/// Writes the log to `writer` in `format`. Text has colors if `ansi` is set.
fn log<S, W>(format: LogFormat, writer: W, ansi: bool) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let layer = tracing_subscriber::fmt::layer().with_writer(writer);
    match format {
        LogFormat::Text => layer.with_ansi(ansi).boxed(),
        LogFormat::Json => layer
            .json()
            .flatten_event(true)
            .with_span_list(false)
            .boxed(),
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
    if let Some(Command::ConfigCheck) = args.command {
        return Server::check(&config);
    }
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
    use std::env;
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use anyhow::anyhow;
    use clap::CommandFactory;
    use serde_json::Value;
    use tracing::info_span;

    use super::*;

    #[test]
    fn describes_the_code_in_the_reference() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("doc/reference.json");
        let reference = shelter::reference_data::reference()
            .command_line(Args::command())
            .to_json();
        if env::var_os("SHELTER_UPDATE_REFERENCE").is_some() {
            fs::write(&path, &reference).unwrap();
        }
        let committed = fs::read_to_string(&path).unwrap_or_default();
        assert!(
            committed == reference,
            "doc/reference.json doesn't describe the code: \
             `SHELTER_UPDATE_REFERENCE=1 cargo test --bin shelter reference` writes it again"
        );
    }

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn json_lines(emit: impl FnOnce()) -> Vec<Value> {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber =
            tracing_subscriber::registry().with(log(LogFormat::Json, move || writer.clone(), true));
        tracing::subscriber::with_default(subscriber, emit);
        let bytes = buffer.0.lock().unwrap();
        str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn writes_an_event_as_a_json_object_on_a_line() {
        let lines = json_lines(|| info!(robots = 2, "reloaded the managed principals"));
        assert_eq!(lines.len(), 1);
        let line = lines[0].as_object().unwrap();
        assert_eq!(line["level"], "INFO");
        assert_eq!(line["message"], "reloaded the managed principals");
        assert_eq!(line["robots"], 2);
        assert_eq!(line["target"], module_path!());
        assert!(line["timestamp"].is_string());
        assert!(!line.contains_key("span"));
    }

    #[test]
    fn writes_the_fields_of_the_request_under_span() {
        let lines = json_lines(|| {
            info_span!("request", method = "GET", uri = "/v2/").in_scope(|| {
                info!(
                    status = 200,
                    latency_ms = 0.25,
                    "finished processing request"
                );
            });
        });
        assert_eq!(lines.len(), 1);
        let line = lines[0].as_object().unwrap();
        assert_eq!(line["message"], "finished processing request");
        assert_eq!(line["status"], 200);
        assert_eq!(line["latency_ms"], 0.25);
        assert_eq!(line["span"]["name"], "request");
        assert_eq!(line["span"]["method"], "GET");
        assert_eq!(line["span"]["uri"], "/v2/");
        assert!(!line.contains_key("spans"));
    }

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
