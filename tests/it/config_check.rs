//! `shelter config-check`, run as a command. These tests don't need the dev
//! stack: `cargo test --test it config_check` runs them without it.

use std::fs::{self, File, Permissions};
use std::io::ErrorKind;
use std::net::TcpListener;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

/// A configuration whose every address is one that nothing listens on.
const CONFIG: &str = r#"
listen = "127.0.0.1:1"
external_url = "https://registry.example.com"

[database]
url_file = "database-url"

[storage]
endpoint = "http://127.0.0.1:1"
region = "us-east-1"
bucket = "shelter"
credentials_file = "s3-credentials"

[auth]
secret_file = "secret"
"#;

const DATABASE_URL: &str = "postgres://shelter:db-secret@127.0.0.1:1/shelter?sslmode=disable";

const OIDC: &str = r#"
[auth.oidc]
issuer = "http://127.0.0.1:1"
credentials_file = "oidc-credentials.json"
"#;

/// A directory with `config` as its `config.toml` and the files that a
/// configuration may name.
fn dir(config: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (name, text) in [
        ("config.toml", config),
        ("database-url", DATABASE_URL),
        ("database-url.fallback", DATABASE_URL),
        (
            "s3-credentials",
            "[default]\naws_access_key_id = key\naws_secret_access_key = s3-secret\n",
        ),
        ("secret", "0123456789abcdef0123456789abcdef"),
        (
            "oidc-credentials.json",
            r#"{"client_id": "shelter", "client_secret": "oidc-secret"}"#,
        ),
        ("principals.toml", include_str!("../../dev/principals.toml")),
    ] {
        fs::write(dir.path().join(name), text).unwrap();
    }
    dir
}

/// `CONFIG` with every file that a configuration may name.
fn every_file() -> String {
    CONFIG
        .replace(
            "url_file = \"database-url\"",
            "url_file = \"database-url\"\nfallback_url_file = \"database-url.fallback\"",
        )
        .replace(
            "secret_file = \"secret\"",
            "secret_file = \"secret\"\nprevious_secret_file = \"secret\"\n\
             principals_file = \"principals.toml\"",
        )
        + OIDC
}

fn shelter(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shelter"));
    command
        .args(args)
        .env_remove("RUST_LOG")
        .env_remove("SHELTER_LOG_FORMAT")
        .env_remove("JOURNAL_STREAM");
    command
}

fn config_check(dir: &Path) -> Output {
    let config = dir.join("config.toml");
    let mut command = shelter(&["config-check", "--log-format", "json", "--config"]);
    command.arg(config).output().unwrap()
}

/// The message of the one error that `output` has in its JSON log, for a
/// command that failed with it.
#[track_caller]
fn error(output: &Output) -> String {
    let log = str::from_utf8(&output.stderr).unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "a start refuses this, so `Server::check` has to as well: {log}"
    );
    assert!(output.stdout.is_empty());
    let lines = lines(output);
    let [line] = lines.as_slice() else {
        panic!("expected one line: {log}");
    };
    assert_eq!(line["level"], "ERROR");
    line["message"].as_str().unwrap().to_owned()
}

#[track_caller]
fn assert_silent_success(output: &Output) {
    let log = str::from_utf8(&output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(0), "{log}");
    assert_eq!(log, "", "a check that finds nothing wrong logs nothing");
    assert!(output.stdout.is_empty());
}

/// Asserts that `config-check` refuses the configuration in `dir` with an
/// error that has `expected` in it, and that a start gives the same one.
#[track_caller]
fn assert_refused_as_by_a_start(dir: &TempDir, expected: &str) {
    let message = error(&config_check(dir.path()));
    assert!(message.contains(expected), "{message}");
    let config = dir.path().join("config.toml");
    let mut start = shelter(&["--log-format", "json", "--config"]);
    assert_eq!(error(&start.arg(config).output().unwrap()), message);
}

#[test]
fn takes_a_valid_configuration_in_silence() {
    assert_silent_success(&config_check(dir(CONFIG).path()));
    assert_silent_success(&config_check(dir(&every_file()).path()));
}

#[test]
fn connects_to_nothing_and_listens_on_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let config = every_file().replace("127.0.0.1:1", &address);
    let dir = dir(&config);
    let url = DATABASE_URL.replace("127.0.0.1:1", &address);
    fs::write(dir.path().join("database-url"), &url).unwrap();
    fs::write(dir.path().join("database-url.fallback"), &url).unwrap();

    assert_silent_success(&config_check(dir.path()));
    let connection = listener.accept();
    assert!(
        connection.is_err_and(|err| err.kind() == ErrorKind::WouldBlock),
        "`Server::check` connected to an address of the configuration, which only a start may"
    );
}

#[test]
fn takes_the_options_before_and_after_the_subcommand() {
    let valid = dir(CONFIG);
    let config = valid.path().join("config.toml");
    let config = config.to_str().unwrap();
    for args in [
        ["--config", config, "config-check"],
        ["config-check", "--config", config],
        ["-c", config, "config-check"],
        ["config-check", "-c", config],
    ] {
        assert_silent_success(&shelter(&args).output().unwrap());
    }

    for args in [
        ["--log-format", "json", "config-check", "-c", "missing.toml"],
        ["-c", "missing.toml", "config-check", "--log-format", "json"],
    ] {
        let message = error(&shelter(&args).output().unwrap());
        assert!(message.starts_with("reading missing.toml: "), "{message}");
    }
}

#[test]
fn logs_the_error_as_text_by_default() {
    let output = shelter(&["config-check", "--config", "missing.toml"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let log = str::from_utf8(&output.stderr).unwrap();
    assert!(
        log.ends_with(
            " ERROR shelter: reading missing.toml: No such file or directory (os error 2)\n"
        ),
        "{log}"
    );
}

/// What `config-check` logs in `format` of a file that isn't TOML, whose
/// error has several lines, to a file whose device and inode are in
/// `JOURNAL_STREAM`, the inode with `offset` added.
fn log_to_a_journal_stream(format: &str, offset: u64) -> String {
    let dir = dir(&CONFIG.replacen("[database]", "[database", 1));
    let log = dir.path().join("log");
    let stream = File::create(&log).unwrap();
    let metadata = stream.metadata().unwrap();
    let journal_stream = format!("{}:{}", metadata.dev(), metadata.ino() + offset);
    let status = shelter(&["config-check", "--log-format", format, "--config"])
        .arg(dir.path().join("config.toml"))
        .env("JOURNAL_STREAM", journal_stream)
        .stderr(stream)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    fs::read_to_string(log).unwrap()
}

#[test]
fn logs_to_the_journal_with_the_priority_on_each_line() {
    let log = log_to_a_journal_stream("text", 0);
    assert!(log.starts_with("<3>shelter: parsing /"), "{log}");
    assert!(log.lines().count() > 1, "{log}");
    assert!(log.lines().all(|line| line.starts_with("<3>")), "{log}");

    let log = log_to_a_journal_stream("json", 0);
    let object = log.strip_prefix("<3>").expect("a line starts with `<N>`");
    let object: Value = serde_json::from_str(object).unwrap();
    assert_eq!(object["level"], "ERROR");
    assert!(object["timestamp"].is_string());
}

#[test]
fn logs_as_usual_to_a_stream_that_is_not_the_journal() {
    let log = log_to_a_journal_stream("text", 1);
    assert!(log.contains(" ERROR shelter: parsing /"), "{log}");
    assert!(!log.contains("<3>"), "{log}");

    let log = log_to_a_journal_stream("json", 1);
    let object: Value = serde_json::from_str(&log).unwrap();
    assert_eq!(object["level"], "ERROR");
}

#[test]
fn refuses_arguments_that_it_does_not_know() {
    let output = shelter(&["config-check", "--unknown"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let output = shelter(&["check-config"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn refuses_a_file_that_is_not_there() {
    let dir = dir(CONFIG);
    fs::remove_file(dir.path().join("config.toml")).unwrap();
    assert_refused_as_by_a_start(&dir, "config.toml: No such file or directory");
}

#[test]
fn refuses_a_configuration_that_a_start_refuses() {
    for (setting, instead, expected) in [
        ("[database]", "[database", "TOML parse error at line 5"),
        ("listen =", "listne =", "unknown field `listne`"),
        ("region = \"us-east-1\"\n", "", "missing field `region`"),
        ("\"127.0.0.1:1\"", "5000", "invalid type: integer `5000`"),
        ("\"127.0.0.1:1\"", "\"localhost\"", "invalid socket address"),
        (
            "https://registry.example.com",
            "https://registry.example.com/v2",
            "expected a URL that ends with the host or the port",
        ),
        (
            "bucket = \"shelter\"",
            "bucket = \"shelter\"\npart_size = \"1MiB\"",
            "expected a size from 5MiB to 5115MiB",
        ),
        (
            "\n[database]",
            "gc_grace = \"0s\"\n[database]",
            "expected a duration from 1s to 36500d",
        ),
        (
            "\n[database]",
            "max_concurrent_uploads = 0\n[database]",
            "expected a nonzero u32",
        ),
        (
            "\n[database]",
            "proxy_protocol = true\n[database]",
            "proxy_protocol needs trusted_proxies",
        ),
    ] {
        assert!(CONFIG.contains(setting));
        let dir = dir(&CONFIG.replacen(setting, instead, 1));
        assert_refused_as_by_a_start(&dir, expected);
    }
}

#[test]
fn refuses_a_file_of_the_configuration_that_a_start_refuses() {
    for (name, text, expected) in [
        ("database-url", "\n", "database-url is empty"),
        (
            "database-url",
            "db.example.com",
            "reading the database URL: ",
        ),
        (
            "database-url",
            "postgres://db.example.com/shelter?sslmode=on",
            "reading the database URL: ",
        ),
        (
            "database-url.fallback",
            "db.example.com",
            "reading the URL of the fallback database: ",
        ),
        (
            "s3-credentials",
            "[default]\naws_access_key_id = key\n",
            "the [default] profile has no aws_secret_access_key",
        ),
        ("secret", "short", "secret has fewer than 32 bytes"),
        (
            "oidc-credentials.json",
            "{}",
            "expected `client_id` and `client_secret`",
        ),
    ] {
        let dir = dir(&every_file());
        fs::write(dir.path().join(name), text).unwrap();
        assert_refused_as_by_a_start(&dir, expected);

        fs::remove_file(dir.path().join(name)).unwrap();
        assert_refused_as_by_a_start(&dir, &format!("{name}: No such file or directory"));
    }
}

#[test]
fn refuses_managed_principals_that_a_start_refuses() {
    let dir = dir(&every_file());
    let principals = dir.path().join("principals.toml");
    fs::write(
        &principals,
        "[[robot]]\nname = \"ci\"\npassword_hash = \"secret\"\n",
    )
    .unwrap();
    let expected = "principals.toml: robot \"ci\": expected an argon2id or a bcrypt hash";
    assert_refused_as_by_a_start(&dir, expected);

    fs::remove_file(&principals).unwrap();
    let expected = "principals.toml: No such file or directory (os error 2)";
    assert_refused_as_by_a_start(&dir, expected);
}

/// The lines of the JSON log of `output`.
#[track_caller]
fn lines(output: &Output) -> Vec<Value> {
    str::from_utf8(&output.stderr)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Runs shelter with `args`, `level` as its `RUST_LOG` and the configuration
/// in `dir`, and asserts that its log has none of `secrets` in it.
#[track_caller]
fn run_without_logging(dir: &Path, args: &[&str], level: &str, secrets: &[&str]) -> Output {
    let output = shelter(args)
        .args(["--log-format", "json", "--config"])
        .arg(dir.join("config.toml"))
        .env("RUST_LOG", level)
        .env("HOME", dir)
        .env_remove("PGPASSFILE")
        .output()
        .unwrap();
    let log = str::from_utf8(&output.stderr).unwrap();
    for secret in secrets {
        assert!(!log.contains(secret), "{secret} is from a URL: {log}");
    }
    output
}

#[test]
fn warns_of_unknown_parameters_of_a_database_url_without_naming_them() {
    let dir = dir(&every_file());
    for (name, parameters) in [
        ("database-url", "passwrd=primary-value"),
        (
            "database-url.fallback",
            "sslpasword=fallback-value&sslkye=other-value",
        ),
    ] {
        let url = format!("{DATABASE_URL}&{parameters}");
        fs::write(dir.path().join(name), url).unwrap();
    }
    let run = |args: &[&str], level: &str| {
        let secrets = [
            "passwrd",
            "primary-value",
            "sslpasword",
            "fallback-value",
            "sslkye",
            "other-value",
        ];
        run_without_logging(dir.path(), args, level, &secrets)
    };

    let check = run(&["config-check"], "info");
    assert_eq!(check.status.code(), Some(0));
    let start = run(&[], "info");
    for output in [&check, &start] {
        let lines = lines(output);
        let warnings: Vec<_> = lines
            .iter()
            .filter(|line| line["level"] == "WARN")
            .map(|line| line["message"].as_str().unwrap())
            .filter(|message| message.contains("unknown"))
            .collect();
        assert_eq!(
            warnings,
            [
                "the database URL has an unknown parameter, which is ignored",
                "the URL of the fallback database has 2 unknown parameters, which are ignored",
            ],
            "{lines:?}"
        );
    }
    assert_eq!(lines(&check).len(), 2);

    run(&["config-check"], "trace");
    assert_silent_success(&run(&["config-check"], "error"));
}

/// The rest of such a password is the name of a parameter to a parser of
/// URLs.
#[test]
fn keeps_a_password_that_is_not_percent_encoded_out_of_the_log() {
    for url in [
        "postgres://127.0.0.1:1/shelter?user=shelter&password=ab&mainpassword123",
        "postgres://shelter:12?mainpassword123@127.0.0.1:1/shelter",
    ] {
        let dir = dir(CONFIG);
        fs::write(dir.path().join("database-url"), url).unwrap();
        for level in ["info", "trace"] {
            let args = ["config-check"];
            let output = run_without_logging(dir.path(), &args, level, &["mainpassword"]);
            assert_eq!(output.status.code(), Some(0));
            let warned = lines(&output).iter().any(|line| {
                line["message"] == "the database URL has an unknown parameter, which is ignored"
            });
            assert!(warned, "{url}: {output:?}");
        }
    }
}

#[test]
fn logs_what_sqlx_says_of_a_password_file() {
    let dir = dir(CONFIG);
    let url = DATABASE_URL.replace(":db-secret", "") + "&passwrd=example-value";
    fs::write(dir.path().join("database-url"), url).unwrap();
    let passwords = dir.path().join("pgpass");
    fs::write(&passwords, "malformed\n").unwrap();
    fs::set_permissions(&passwords, Permissions::from_mode(0o600)).unwrap();
    let check = |level: &str| {
        shelter(&["config-check", "--log-format", "json", "--config"])
            .arg(dir.path().join("config.toml"))
            .env("PGPASSFILE", &passwords)
            .env("HOME", dir.path())
            .env("RUST_LOG", level)
            .output()
            .unwrap()
    };

    let output = check("info");
    assert_eq!(output.status.code(), Some(0));
    let lines = lines(&output);
    let [sqlx, shelter] = lines.as_slice() else {
        panic!("expected a warning of sqlx and one of shelter: {lines:?}");
    };
    assert_eq!(sqlx["level"], "WARN");
    assert_eq!(sqlx["target"], "sqlx_postgres::options::pgpass");
    assert_eq!(
        shelter["message"],
        "the database URL has an unknown parameter, which is ignored"
    );

    assert_silent_success(&check("error"));
}
