use std::path::Path;

use snafu::{OptionExt as _, ResultExt as _, ensure};

use super::{
    AnalysisSnafu, DataError, Error, InvalidSnafu, OptionSnafu, Ordered, TimestampSnafu, io,
};
use time::{Bounds, SECOND};

mod extract;
mod series;
mod summarize;
mod time;

pub(super) const LOGO: &str = "/api/v2/organizations/{organization_id}/logo";
pub(super) const CONTROL: &str = "/api/v2/device/control";
const HORIZON: usize = 600;
const LIFECYCLE: [&str; 10] = [
    "process",
    "boot",
    "start_ts_us",
    "first_server_ts_us",
    "last_server_ts_us",
    "stop_ts_us",
    "cpu_seconds",
    "wall_seconds",
    "memory_peak_bytes",
    "end_reason",
];

#[derive(Debug)]
enum Action {
    Extract,
    Summarize {
        windows: Vec<(String, Bounds)>,
        analysis_end: Option<f64>,
    },
    Series {
        range: Bounds,
    },
}

#[derive(Debug)]
struct Options<'a> {
    source: &'a Path,
    out: &'a Path,
    action: Action,
}

fn window_name(value: &str) -> Result<(&str, &str), Error> {
    let (name, interval) = value.split_once('=').filter(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    }).context(OptionSnafu {
        message: "Invalid --window: expected <name>=<start>/<end>; name must use letters, digits, _ or - and start with a letter",
    })?;
    let process = name
        .strip_prefix('p')
        .is_some_and(|tail| !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit()));
    ensure!(
        name != "all" && !process,
        OptionSnafu {
            message: format!("Reserved window name: {name}")
        }
    );
    Ok((name, interval))
}

fn parse_options(args: &[String]) -> Result<Options<'_>, Error> {
    let usage = || OptionSnafu {
        message: "Usage: cargo xtask bench analyze <extract|summarize|series> <source> --out <output> [--window <name>=<start>/<end>] [--analysis-end <iso>] [--series-range <start>/<end>]",
    };
    let [command, source, flags @ ..] = args else {
        return usage().fail();
    };
    ensure!(
        matches!(command.as_str(), "extract" | "summarize" | "series")
            && !source.is_empty()
            && !source.starts_with("--"),
        usage()
    );
    let mut out = None;
    let mut analysis_end = None;
    let mut series_range = None;
    let mut windows = Vec::new();
    for pair in flags.chunks(2) {
        let flag = pair[0].as_str();
        ensure!(
            flag == "--out"
                || (command != "extract"
                    && matches!(flag, "--window" | "--analysis-end" | "--series-range")),
            OptionSnafu {
                message: format!("Unsupported option: {flag}")
            }
        );
        ensure!(
            flag != "--series-range" || command == "series",
            OptionSnafu {
                message: "--series-range is only supported by series"
            }
        );
        let value = pair
            .get(1)
            .filter(|v| !v.is_empty() && !v.starts_with("--"))
            .with_context(|| OptionSnafu {
                message: format!("Missing value for {flag}"),
            })?;
        match flag {
            "--out" if out.is_none() => out = Some(Path::new(value)),
            "--analysis-end" if analysis_end.is_none() => {
                analysis_end = Some(time::timestamp(value)?);
            }
            "--series-range" if series_range.is_none() => {
                series_range = Some(time::interval(value)?);
            }
            "--window" => {
                let (name, interval) = window_name(value)?;
                ensure!(
                    !windows.iter().any(|(key, _)| key == name),
                    OptionSnafu {
                        message: format!("Duplicate window name: {name}")
                    }
                );
                windows.push((name.to_owned(), time::interval(interval)?));
            }
            _ => {
                return OptionSnafu {
                    message: format!("Duplicate option: {flag}"),
                }
                .fail();
            }
        }
    }
    let out = out.context(OptionSnafu {
        message: "Missing required option: --out",
    })?;
    let action = match command.as_str() {
        "extract" => Action::Extract,
        "series" => Action::Series {
            range: series_range.context(OptionSnafu {
                message: "Missing required option for series: --series-range",
            })?,
        },
        _ => Action::Summarize {
            windows,
            analysis_end,
        },
    };
    Ok(Options {
        source: Path::new(source),
        out,
        action,
    })
}

pub(super) fn run(args: &[String]) -> Result<(), Error> {
    let Options {
        source,
        out,
        action,
    } = parse_options(args)?;
    match action {
        Action::Extract => {
            let counts = extract::extract(source, out).context(AnalysisSnafu)?;
            let json = serde_json::to_string(&counts)
                .map_err(DataError::from)
                .context(AnalysisSnafu)?;
            tracing::info!(target: "bench_result", "{json}");
            Ok(())
        }
        Action::Summarize {
            windows,
            analysis_end,
        } => summarize::summarize(source, out, &windows, analysis_end),
        Action::Series { range } => series::series(source, out, range),
    }
    .context(AnalysisSnafu)
}

pub(super) fn experiment(base: &Path, start: f64, end: f64) -> Result<(), DataError> {
    let analysis = base.join("analysis");
    let bounds = Bounds { start, end };
    extract::extract(&base.join("raw/natsume-bench.jsonl"), &analysis)?;
    summarize::summarize(
        &analysis,
        &analysis.join("summary.json"),
        &[("steady".to_owned(), bounds)],
        None,
    )?;
    series::series(&analysis, &analysis.join("series"), bounds)
}

struct Request<'a> {
    timestamp: f64,
    duration: f64,
    process: &'a str,
    event: &'a str,
    route: &'a str,
    status: &'a str,
    method: &'a str,
}

impl Request<'_> {
    fn reconnect(&self, start: f64) -> Option<(usize, f64)> {
        if self.route != CONTROL
            || self.status != "101"
            || !start.is_finite()
            || !self.timestamp.is_finite()
        {
            return None;
        }
        let delay = self.timestamp - start;
        let second = usize::try_from(time::bucket(delay, SECOND)).ok()?;
        (second < HORIZON).then_some((second, delay))
    }
}

fn requests(
    dataset: &Path,
    mut visit: impl FnMut(&Request<'_>) -> Result<(), DataError>,
) -> Result<(), DataError> {
    io::rows(&dataset.join("requests.csv.gz"), |row| {
        visit(&Request {
            timestamp: io::numeric_text(row.get("ts_us")?),
            duration: io::numeric_text(row.get("duration_us")?),
            process: row.get("process")?,
            event: row.get("event")?,
            route: row.get("route")?,
            status: row.get("status")?,
            method: row.get("method")?,
        })
    })
}

pub(super) fn percentile<T: Copy>(ordered: &[T], point: usize) -> Option<T> {
    let rank = (ordered.len() * point).div_ceil(100);
    ordered.get(rank.saturating_sub(1)).copied()
}

pub(super) fn number(value: f64) -> Result<String, DataError> {
    if value.is_finite() {
        Ok(serde_json_canonicalizer::to_string(&value)?)
    } else {
        Ok(if value.is_nan() {
            "NaN"
        } else if value.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned())
    }
}

struct Process {
    name: String,
    start: f64,
    fields: Ordered<String>,
    reconnect: Vec<u64>,
}

fn processes(dataset: &Path) -> Result<Vec<Process>, DataError> {
    let mut processes = Vec::new();
    io::rows(&dataset.join("lifecycle.csv"), |row| {
        processes.push(Process {
            name: row.get("process")?.to_owned(),
            start: io::numeric_text(row.get("start_ts_us")?),
            fields: Ordered(
                row.entries()
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect(),
            ),
            reconnect: vec![0; HORIZON],
        });
        Ok(())
    })?;
    Ok(processes)
}

impl Process {
    fn record_reconnect(&mut self, request: &Request<'_>) -> Option<f64> {
        let (second, delay) = request.reconnect(self.start)?;
        self.reconnect[second] += 1;
        Some(delay)
    }
}

#[cfg(test)]
mod tests;
