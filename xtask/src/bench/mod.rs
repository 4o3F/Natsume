//! Offline journal analysis. Only the independent leak check needs the raw log again.

use std::path::Path;

use clap::Subcommand;
use serde::{Serialize, Serializer};
use snafu::{ResultExt as _, Snafu};

mod analyze;
mod anonymized;
mod io;

#[derive(Subcommand)]
pub(super) enum Command {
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
    #[snafu(context(false))]
    File { source: std::io::Error },
    #[snafu(context(false))]
    Json { source: serde_json::Error },
    #[snafu(context(false))]
    Pattern { source: regex::Error },
    #[snafu(context(false))]
    Integer { source: std::num::ParseIntError },
    #[snafu(context(false))]
    Float { source: std::num::ParseFloatError },
    #[snafu(display("{reason}"))]
    Invalid { reason: &'static str },
}

pub(super) fn run(command: Command) -> Result<(), Error> {
    match command {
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
