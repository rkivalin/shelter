use std::env;
use std::fmt;
use std::fs::File;
use std::io::{self, IsTerminal};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use shelter::config::Config;
use shelter::server::Server;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tracing::level_filters::LevelFilter;
use tracing::{Event, Level, Subscriber, error, info};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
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

/// What the log is written to.
#[derive(Clone, Copy, PartialEq)]
enum Output {
    Terminal,
    /// The stream that systemd connects a service to the journal with
    Journal,
    /// A file, a pipe or anything else
    Other,
}

impl Output {
    /// Tells what `stream` is. `journal_stream` is the value of
    /// `JOURNAL_STREAM` in the environment.
    fn of(stream: &(impl AsFd + IsTerminal), journal_stream: Option<&str>) -> Self {
        if stream.is_terminal() {
            Self::Terminal
        } else if is_journal(stream, journal_stream) {
            Self::Journal
        } else {
            Self::Other
        }
    }
}

/// Whether `stream` is the one that `journal_stream` names by its device and
/// inode, as systemd sets `JOURNAL_STREAM` for a service. A process whose
/// output goes elsewhere may have inherited the variable.
fn is_journal(stream: &impl AsFd, journal_stream: Option<&str>) -> bool {
    let Some((device, inode)) = journal_stream.and_then(|value| value.split_once(':')) else {
        return false;
    };
    let (Ok(device), Ok(inode)) = (device.parse::<u64>(), inode.parse::<u64>()) else {
        return false;
    };
    stream
        .as_fd()
        .try_clone_to_owned()
        .and_then(|stream| File::from(stream).metadata())
        .is_ok_and(|metadata| (metadata.dev(), metadata.ino()) == (device, inode))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env_lossy();
    let output = Output::of(&io::stderr(), env::var("JOURNAL_STREAM").ok().as_deref());
    tracing_subscriber::registry()
        .with(filter)
        .with(log(args.log_format, io::stderr, output))
        .init();

    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("{}", describe(&err));
            ExitCode::FAILURE
        }
    }
}

/// Writes the log to `writer` in `format`, as `output` takes it: text has
/// colors on a terminal, and the journal gets the priority of each event, and
/// text without the time and the level, which it keeps itself.
fn log<S, W>(format: LogFormat, writer: W, output: Output) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let layer = tracing_subscriber::fmt::layer().with_writer(writer);
    match format {
        LogFormat::Text => {
            let layer = layer.with_ansi(output == Output::Terminal);
            match output {
                Output::Journal => layer
                    .without_time()
                    .with_level(false)
                    .map_event_format(Prioritized)
                    .boxed(),
                Output::Terminal | Output::Other => layer.boxed(),
            }
        }
        LogFormat::Json => {
            let layer = layer.json().flatten_event(true).with_span_list(false);
            match output {
                Output::Journal => layer.map_event_format(Prioritized).boxed(),
                Output::Terminal | Output::Other => layer.boxed(),
            }
        }
    }
}

/// Starts each line of the events that another format writes with their
/// priority, as `<N>`, which the journal takes off the line (sd-daemon(3)).
/// The journal reads each line as an entry of its own, so an event of several
/// lines needs it on all of them.
struct Prioritized<F>(F);

impl<S, N, F> FormatEvent<S, N> for Prioritized<F>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    N: for<'writer> FormatFields<'writer> + 'static,
    F: FormatEvent<S, N>,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut text = String::new();
        self.0.format_event(ctx, Writer::new(&mut text), event)?;
        let priority = priority(event.metadata().level());
        text.lines()
            .try_for_each(|line| writeln!(writer, "<{priority}>{line}"))
    }
}

/// The syslog priority of `level`.
fn priority(level: &Level) -> u8 {
    match *level {
        Level::ERROR => 3,
        Level::WARN => 4,
        Level::INFO => 6,
        Level::DEBUG | Level::TRACE => 7,
    }
}

/// Joins an error and its causes into one message, leaving out a cause that
/// the message before it already ends with. A cause may have several lines,
/// as an error in the syntax of the configuration has.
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
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use anyhow::anyhow;
    use clap::CommandFactory;
    use serde_json::Value;
    use tracing::{debug, info_span, trace, warn};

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

    /// What `emit` logs in `format` to `output`.
    fn logged(format: LogFormat, output: Output, emit: impl FnOnce()) -> String {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber =
            tracing_subscriber::registry().with(log(format, move || writer.clone(), output));
        tracing::subscriber::with_default(subscriber, emit);
        let bytes = buffer.0.lock().unwrap();
        str::from_utf8(&bytes).unwrap().to_owned()
    }

    fn json_lines(emit: impl FnOnce()) -> Vec<Value> {
        logged(LogFormat::Json, Output::Terminal, emit)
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

    fn an_event_of_each_level() {
        error!("an error");
        warn!("a warning");
        info!("a note");
        debug!("a detail");
        trace!("a step");
    }

    #[test]
    fn gives_the_journal_the_priority_of_each_level() {
        let target = module_path!();
        assert_eq!(
            logged(LogFormat::Text, Output::Journal, an_event_of_each_level),
            format!(
                "<3>{target}: an error\n\
                 <4>{target}: a warning\n\
                 <6>{target}: a note\n\
                 <7>{target}: a detail\n\
                 <7>{target}: a step\n"
            ),
            "a line for the journal is `<N>` and the event, without a time, a level or colors"
        );
    }

    #[test]
    fn gives_the_journal_the_rest_of_a_line_of_text_as_it_is_elsewhere() {
        let emit = || {
            info_span!("request", method = "GET", uri = "/v2/").in_scope(|| {
                info!(
                    status = 200,
                    "finished \u{1b}[1mprocessing\u{1b}[0m request"
                )
            });
        };
        let elsewhere = logged(LogFormat::Text, Output::Other, emit);
        let (_, rest) = elsewhere.split_once("  INFO ").unwrap();
        let line = logged(LogFormat::Text, Output::Journal, emit);
        assert_eq!(line, format!("<6>{rest}"));
        assert!(line.starts_with("<6>request{method=\"GET\" uri=\"/v2/\"}: "));
        assert!(!line.contains('\u{1b}'), "{line:?}");
    }

    #[test]
    fn gives_the_journal_the_priority_on_each_line_of_an_event() {
        let log = logged(LogFormat::Text, Output::Journal, || {
            error!("TOML parse error\n  |\n\n<6>5 | [database");
        });
        assert_eq!(
            log,
            format!(
                "<3>{}: TOML parse error\n<3>  |\n<3>\n<3><6>5 | [database\n",
                module_path!()
            ),
            "the journal takes a line without `<N>` as an entry of the default priority"
        );
    }

    #[test]
    fn gives_the_journal_the_same_json_object_after_the_priority() {
        let emit = || {
            info_span!("request", method = "GET")
                .in_scope(|| error!(status = 500, "response\nfailed"));
        };
        let object = |line: &str| {
            let mut object: Value = serde_json::from_str(line).unwrap();
            let timestamp = object.as_object_mut().unwrap().remove("timestamp");
            assert!(timestamp.unwrap().is_string());
            object
        };
        let elsewhere = logged(LogFormat::Json, Output::Other, emit);
        let log = logged(LogFormat::Json, Output::Journal, emit);
        assert_eq!(log.lines().count(), 1, "{log}");
        let line = log.strip_prefix("<3>").expect("a line starts with `<N>`");
        assert_eq!(object(line), object(&elsewhere));
        assert_eq!(object(line)["level"], "ERROR");
    }

    #[test]
    fn takes_only_the_stream_that_systemd_names_for_the_journal() {
        let stream = tempfile::tempfile().unwrap();
        let metadata = stream.metadata().unwrap();
        let (device, inode) = (metadata.dev(), metadata.ino());
        let output = |value: &str| Output::of(&stream, Some(value));
        assert!(output(&format!("{device}:{inode}")) == Output::Journal);

        assert!(Output::of(&stream, None) == Output::Other);
        for value in [
            format!("{device}:{}", inode + 1),
            format!("{}:{inode}", device + 1),
            format!("{inode}"),
            format!("{device}:"),
            format!(":{inode}"),
            format!("{device}:{inode}:"),
            format!("{device}:{inode} "),
            "journal:stream".to_owned(),
            ":".to_owned(),
            String::new(),
        ] {
            assert!(
                output(&value) == Output::Other,
                "JOURNAL_STREAM={value:?} doesn't name the stream {device}:{inode}"
            );
        }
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
