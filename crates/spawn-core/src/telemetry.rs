//! Structured logging shared by every Spawn binary.
//!
//! Logs go to **stderr** so that stdout stays reserved for command output
//! (the CLI's `--json` contract), or to a file for services, which have no
//! console ([`init_to`]). The filter is read from [`LOG_ENV`]
//! using `tracing` target syntax, e.g. `info` or `warn,spawn_orch_web=debug`.

use std::{
    fs::{self, OpenOptions},
    io,
    path::PathBuf,
    str::FromStr,
    sync::Mutex,
};

use tracing_subscriber::{
    filter::{LevelFilter, ParseError, Targets},
    fmt,
    layer::SubscriberExt,
    util::{SubscriberInitExt, TryInitError},
};

/// Environment variable holding the log filter.
pub const LOG_ENV: &str = "SPAWN_LOG";

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// One JSON object per line. Use for services and log shipping.
    Json,
    /// Human-readable lines. Use for interactive tools.
    Pretty,
}

/// Errors raised while initialising telemetry.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// The [`LOG_ENV`] value is not a valid filter.
    #[error("invalid {LOG_ENV} filter {value:?}: {source}")]
    InvalidFilter {
        /// The rejected filter string.
        value: String,
        /// Parser error.
        #[source]
        source: ParseError,
    },
    /// A global subscriber was already installed in this process.
    #[error("a global tracing subscriber is already installed")]
    AlreadyInitialised(#[from] TryInitError),
    /// The log file could not be opened.
    #[error("cannot open log file {path}: {source}")]
    LogFile {
        /// The file.
        path: String,
        /// The cause.
        source: io::Error,
    },
}

/// Where logs go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogOutput {
    /// Standard error.
    Stderr,
    /// Appended to a file. A file over [`MAX_LOG_BYTES`] is renamed to
    /// `<name>.old` (replacing the previous one) when logging starts.
    File(PathBuf),
}

/// Size at which a log file is rotated at startup.
pub const MAX_LOG_BYTES: u64 = 10_000_000;

fn open_log(path: &PathBuf) -> Result<fs::File, TelemetryError> {
    let err = |source| TelemetryError::LogFile {
        path: path.display().to_string(),
        source,
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(err)?;
    }
    if fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        let mut old = path.as_os_str().to_owned();
        old.push(".old");
        let _ = fs::rename(path, PathBuf::from(old));
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(err)
}

/// Parses a filter string; an empty string means `info`.
///
/// # Errors
/// Returns [`TelemetryError::InvalidFilter`] for malformed filters.
pub fn parse_filter(value: &str) -> Result<Targets, TelemetryError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(Targets::new().with_default(LevelFilter::INFO));
    }
    Targets::from_str(trimmed).map_err(|source| TelemetryError::InvalidFilter {
        value: trimmed.to_owned(),
        source,
    })
}

/// Installs the global subscriber and logs a startup line.
///
/// `service` and `version` identify the binary (pass `env!("CARGO_PKG_VERSION")`
/// from the binary crate so the version is the binary's, not this crate's).
///
/// # Errors
/// Fails on an invalid [`LOG_ENV`] filter or if a subscriber is already set.
pub fn init(
    service: &'static str,
    version: &'static str,
    format: LogFormat,
) -> Result<(), TelemetryError> {
    init_to(service, version, format, &LogOutput::Stderr)
}

/// Like [`init`], writing to `output`.
///
/// # Errors
/// As [`init`], or [`TelemetryError::LogFile`].
pub fn init_to(
    service: &'static str,
    version: &'static str,
    format: LogFormat,
    output: &LogOutput,
) -> Result<(), TelemetryError> {
    let filter = parse_filter(&std::env::var(LOG_ENV).unwrap_or_default())?;
    let registry = tracing_subscriber::registry().with(filter);

    match (format, output) {
        (LogFormat::Json, LogOutput::Stderr) => registry
            .with(
                fmt::layer()
                    .json()
                    .with_writer(std::io::stderr)
                    .with_current_span(false),
            )
            .try_init()?,
        (LogFormat::Json, LogOutput::File(path)) => registry
            .with(
                fmt::layer()
                    .json()
                    .with_writer(Mutex::new(open_log(path)?))
                    .with_current_span(false),
            )
            .try_init()?,
        (LogFormat::Pretty, LogOutput::Stderr) => registry
            .with(fmt::layer().with_writer(std::io::stderr).with_target(false))
            .try_init()?,
        (LogFormat::Pretty, LogOutput::File(path)) => registry
            .with(
                fmt::layer()
                    .with_writer(Mutex::new(open_log(path)?))
                    .with_ansi(false)
                    .with_target(false),
            )
            .try_init()?,
    }

    tracing::info!(service, version, "telemetry initialised");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_filter_defaults_to_info() {
        let filter = parse_filter("  ").unwrap();
        assert!(filter.would_enable("anything", &tracing::Level::INFO));
        assert!(!filter.would_enable("anything", &tracing::Level::DEBUG));
    }

    #[test]
    fn target_directives_are_honoured() {
        let filter = parse_filter("warn,spawn_orch_web=debug").unwrap();
        assert!(filter.would_enable("spawn_orch_web", &tracing::Level::DEBUG));
        assert!(!filter.would_enable("spawn_agent", &tracing::Level::INFO));
    }

    #[test]
    fn malformed_filter_is_rejected() {
        let err = parse_filter("spawn=notalevel").unwrap_err();
        assert!(matches!(err, TelemetryError::InvalidFilter { .. }));
    }
}
