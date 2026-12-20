//! Benchmark orchestration, journal analysis and offline reporting.

use std::path::Path;

use clap::Subcommand;
use serde::{Serialize, Serializer};
use snafu::{OptionExt as _, ResultExt as _, Snafu};

mod analyze;
mod anonymized;
mod experiment;
mod io;
mod json;

#[derive(Subcommand)]
pub(super) enum Command {
    /// Run a two-host experiment with <config.toml>.
    Run { args: Vec<String> },
    /// Prepare a capacity baseline with <devices> <config.toml>.
    Prepare { args: Vec<String> },
    /// Bootstrap the synthetic operator with <config.toml>.
    Bootstrap { args: Vec<String> },
    /// Recalculate metrics from <directory>.
    Summary { args: Vec<String> },
    /// Compare a burst with field reconnects using <directory> [field.json].
    Compare { args: Vec<String> },
    /// Assemble the B0, B1a and B2 report for [YYYY-MM-DD].
    Report { args: Vec<String> },
    /// Analyze a CPU profile with <directory> [flamegraph-directory].
    Perf { args: Vec<String> },
    /// Switch profiling builds with on|off|on-fp <config.toml>.
    Symbols { args: Vec<String> },
    /// Run extract, summarize or series with a source and --out destination.
    #[command(disable_help_flag = true)]
    Analyze { args: Vec<String> },
    /// Check every file in a dataset against sensitive values in the raw journal.
    #[command(disable_help_flag = true)]
    CheckAnonymized {
        #[arg(value_name = "RAW DATASET")]
        args: Vec<String>,
    },
}

#[derive(Debug, Snafu)]
pub(super) enum Error {
    #[snafu(display("{message}"))]
    Option { message: String },
    #[snafu(display(
        "Invalid timestamp \"{value}\": expected ISO 8601 with Z or ±HH:MM offset and at most six fractional digits"
    ))]
    Timestamp {
        value: String,
        source: chrono::ParseError,
    },
    #[snafu(display(
        "Analysis failed; check arguments, permissions and input format. Regenerate the command's outputs before use."
    ))]
    Analysis { source: DataError },
    #[snafu(display("Anonymization check failed; check arguments, permissions and input format."))]
    Check { source: DataError },
    #[snafu(display("{source}"))]
    Experiment { source: DataError },
    #[snafu(display("{counts}"))]
    Leaks { counts: String },
}

impl Error {
    pub(super) fn report(&self) {
        if let Self::Leaks { .. } = self {
            tracing::info!(target: "bench_result", "{self}");
        } else {
            tracing::error!("{self}");
        }
    }
}

#[derive(Debug, Snafu)]
pub(super) enum DataError {
    #[snafu(display("{source}"), context(false))]
    File { source: std::io::Error },
    #[snafu(display("Invalid benchmark JSON"), context(false))]
    Json { source: serde_json::Error },
    #[snafu(context(false))]
    Pattern { source: regex::Error },
    #[snafu(display("Invalid integer in benchmark data"), context(false))]
    Integer { source: std::num::ParseIntError },
    #[snafu(display("Invalid number in benchmark data"), context(false))]
    Float { source: std::num::ParseFloatError },
    #[snafu(display("Cannot read the local clock"), context(false))]
    Clock { source: std::time::SystemTimeError },
    #[snafu(display("Experiment {name} did not complete cleanly"))]
    RunFailed {
        name: String,
        #[snafu(source(from(DataError, Box::new)))]
        source: Box<DataError>,
    },
    #[snafu(display("{program} failed ({status})"))]
    Command {
        program: &'static str,
        status: std::process::ExitStatus,
    },
    #[snafu(display("Invalid experiment TOML"), context(false))]
    Toml { source: toml::de::Error },
    #[snafu(display("Invalid hosts.server_url"), context(false))]
    Url { source: url::ParseError },
    #[snafu(display("{message}"))]
    Validation { message: String },
    #[snafu(display("{reason}"))]
    Invalid { reason: &'static str },
}

fn directory(args: &[String]) -> Result<&str, Error> {
    args.first().map(String::as_str).context(OptionSnafu {
        message: "Expected experiment directory",
    })
}

pub(super) fn run(command: Command) -> Result<(), Error> {
    match command {
        Command::Run { args } => match args.as_slice() {
            [config] => experiment::run(config),
            _ => InvalidSnafu {
                reason: "Usage: cargo xtask bench run experiment.toml",
            }
            .fail(),
        }
        .context(ExperimentSnafu),
        Command::Prepare { args } => match args.as_slice() {
            [devices, config] => experiment::prepare(devices, config),
            _ => InvalidSnafu {
                reason: "Usage: cargo xtask bench prepare devices experiment.toml",
            }
            .fail(),
        }
        .context(ExperimentSnafu),
        Command::Bootstrap { args } => match args.as_slice() {
            [config] => experiment::bootstrap(config),
            _ => InvalidSnafu {
                reason: "Usage: cargo xtask bench bootstrap experiment.toml",
            }
            .fail(),
        }
        .context(ExperimentSnafu),
        Command::Symbols { args } => match args.as_slice() {
            [mode, config] if matches!(mode.as_str(), "on" | "off" | "on-fp") => {
                experiment::symbols(mode, config)
            }
            _ => InvalidSnafu {
                reason: "Usage: cargo xtask bench symbols on|off|on-fp experiment.toml",
            }
            .fail(),
        }
        .context(ExperimentSnafu),
        Command::Summary { args } => {
            experiment::summary(Path::new(directory(&args)?)).context(ExperimentSnafu)
        }
        Command::Compare { args } => experiment::compare(
            Path::new(directory(&args)?),
            args.get(1).map(String::as_str),
        )
        .context(ExperimentSnafu),
        Command::Report { args } => {
            experiment::report(args.first().map(String::as_str)).context(ExperimentSnafu)
        }
        Command::Perf { args } => {
            experiment::perf(directory(&args)?, args.get(1).map(String::as_str))
                .context(ExperimentSnafu)
        }
        Command::Analyze { args } => analyze::run(&args),
        Command::CheckAnonymized { args } => {
            let [raw, dataset] = args.as_slice() else {
                return InvalidSnafu {
                    reason: "Invalid arguments",
                }
                .fail()
                .context(CheckSnafu);
            };
            let hits = anonymized::check(Path::new(raw), Path::new(dataset)).context(CheckSnafu)?;
            if !hits.0.is_empty() {
                let counts = serde_json::to_string(&hits)
                    .map_err(DataError::from)
                    .context(CheckSnafu)?;
                return LeaksSnafu { counts }.fail();
            }
            tracing::info!(target: "bench_result", "PASS: no inventoried sensitive values found");
            Ok(())
        }
    }
}

// These objects have few keys. JSON.stringify emits them in encounter order.
#[derive(Default, Debug)]
struct Ordered<T>(Vec<(String, T)>);

impl<T: Serialize> Serialize for Ordered<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
    }
}

impl<T: std::ops::AddAssign> Ordered<T> {
    fn increment(&mut self, key: &str, amount: T) {
        if let Some((_, count)) = self.0.iter_mut().find(|(name, _)| name == key) {
            *count += amount;
        } else {
            self.0.push((key.to_owned(), amount));
        }
    }
}

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for Ordered<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<T>(std::marker::PhantomData<T>);
        impl<'de, T: serde::Deserialize<'de>> serde::de::Visitor<'de> for Entries<T> {
            type Value = Ordered<T>;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an object with ordered fields")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut input: M,
            ) -> Result<Self::Value, M::Error> {
                let mut entries = Vec::new();
                while let Some(pair) = input.next_entry()? {
                    entries.push(pair);
                }
                Ok(Ordered(entries))
            }
        }
        deserializer.deserialize_map(Entries(std::marker::PhantomData))
    }
}
