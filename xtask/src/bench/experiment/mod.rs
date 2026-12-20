//! Two-host experiments and reports built from their recorded inputs.

use std::{fmt::Write as _, fs, path::Path};

use chrono::{DateTime, SecondsFormat};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use snafu::OptionExt as _;

use super::{DataError, InvalidSnafu, Ordered, ValidationSnafu, analyze, io, json};
use config::{Action, Experiment, Graph, Kind};

mod actions;
mod clock;
mod compare;
mod config;
mod perf;
mod remote;
mod report;
mod runner;
mod summary;

pub(super) use compare::compare;
pub(super) use perf::perf;
pub(super) use remote::{bootstrap, prepare, symbols};
pub(super) use report::report;
pub(super) use runner::run;
pub(super) use summary::summary;

const RESULTS: &str = "context/bench/data/results";
const INPUT: &str = "/home/icpc/natsume-bench/B0";
const SECOND: f64 = 1_000_000.;

type Result<T> = std::result::Result<T, DataError>;

fn read<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn scenario(e: &Experiment, total: u64, export_at: Option<u64>) -> Result<String> {
    let mut text = format!(
        "devices = {}\noperators = {}\nramp = \"{}s\"\nduration = \"{total}s\"\nlogo_interval = \"{}s\"\n",
        e.devices, e.tabs, e.ramp_seconds, e.logo_interval_seconds
    );
    if let Some(at) = export_at {
        let _ = writeln!(text, "[[events]]\nat = \"{at}s\"\naction = \"export\"");
    }
    text.push_str("[panel_rates]\n");
    let rates = e
        .panel_rates
        .0
        .iter()
        .map(|(route, rate)| Ok(format!("\"{route}\" = {}", analyze::number(*rate)?)))
        .collect::<Result<Vec<_>>>()?;
    text.push_str(&rates.join("\n"));
    text.push('\n');
    Ok(text)
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[expect(
    clippy::struct_field_names,
    reason = "Clock fields retain their microsecond units from window.json"
)]
struct Clock {
    offset_us: f64,
    #[serde(default)]
    rtt_us: f64,
    local_ts_us: Option<f64>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
struct Clocks {
    #[serde(rename = "A")]
    server: Clock,
    #[serde(rename = "B")]
    loadgen: Clock,
}

impl Clocks {
    fn difference(self) -> f64 {
        self.loadgen.offset_us - self.server.offset_us
    }
}

#[derive(Deserialize, Default)]
struct Alignment {
    #[serde(default, rename = "clock_B_minus_A_us")]
    offset: f64,
    clock_start: Option<Clocks>,
    clock_end: Option<Clocks>,
}

impl Alignment {
    fn server_timestamp(&self, raw: f64) -> f64 {
        if let (Some(start), Some(end)) = (self.clock_start, self.clock_end)
            && let (Some(first), Some(last)) = (start.server.local_ts_us, end.server.local_ts_us)
        {
            let a = first + start.server.offset_us;
            let b = last + end.server.offset_us;
            if b > a {
                let initial = start.difference();
                let slope = (end.difference() - initial) / (b - a);
                return (raw - initial + slope * a) / (1. + slope);
            }
        }
        raw - self.offset
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "Date.toISOString truncates fractional milliseconds"
)]
fn iso(micros: f64) -> Result<String> {
    let date = DateTime::from_timestamp_millis((micros / 1000.) as i64).context(InvalidSnafu {
        reason: "Invalid experiment timestamp",
    })?;
    Ok(date.to_rfc3339_opts(SecondsFormat::Millis, true))
}

// JavaScript rounds exact decimal ties away from zero, including 0.125 at two places.
fn fixed(value: f64, digits: usize) -> String {
    let scale = if digits == 2 { 4. } else { 8. };
    let magnitude = value.abs();
    let rounded = if (magnitude * scale).fract().total_cmp(&0.5).is_eq() {
        magnitude.next_up()
    } else {
        magnitude
    };
    let sign = if value < 0. { "-" } else { "" };
    format!("{sign}{rounded:.digits$}")
}

fn optional(value: Option<f64>) -> Result<String> {
    value.map_or_else(|| Ok("null".to_owned()), analyze::number)
}

#[derive(Serialize, Default, Debug)]
struct Stats {
    count: usize,
    min: Option<f64>,
    p50: Option<f64>,
    p95: Option<f64>,
    p99: Option<f64>,
    max: Option<f64>,
    mean: Option<f64>,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Sample counts fit exactly in a JavaScript safe integer"
)]
fn stats(mut values: Vec<f64>) -> Stats {
    values.sort_by(f64::total_cmp);
    let count = values.len();
    Stats {
        count,
        min: values.first().copied(),
        p50: analyze::percentile(&values, 50),
        p95: analyze::percentile(&values, 95),
        p99: analyze::percentile(&values, 99),
        max: values.last().copied(),
        mean: (!values.is_empty()).then(|| values.iter().sum::<f64>() / count as f64),
    }
}

#[derive(Default)]
struct Latencies(Vec<(String, Vec<f64>)>);

impl Latencies {
    fn add(&mut self, key: &str, duration: f64) {
        if let Some((_, samples)) = self.0.iter_mut().find(|(name, _)| name == key) {
            samples.push(duration);
        } else {
            self.0.push((key.to_owned(), vec![duration]));
        }
    }

    fn finish(self) -> Ordered<Stats> {
        let mut groups = self.0;
        // JSON.stringify enumerates integer status keys before other keys.
        groups.sort_by_key(|(key, _)| key.parse::<u32>().unwrap_or(u32::MAX));
        Ordered(
            groups
                .into_iter()
                .map(|(key, values)| (key, stats(values)))
                .collect(),
        )
    }
}

#[derive(Default)]
struct Intervals(Vec<(f64, i32)>);

impl Intervals {
    fn add(&mut self, end: f64, duration: f64) {
        self.0.extend([(end - duration, 1), (end, -1)]);
    }

    fn peak(mut self) -> i32 {
        self.0
            .sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut current = 0;
        let mut result = 0;
        for (_, delta) in self.0 {
            current += delta;
            result = result.max(current);
        }
        result
    }
}

struct Event<'a> {
    time: f64,
    duration: f64,
    kind: &'a str,
    detail: &'a str,
    device: &'a str,
}

impl Event<'_> {
    fn handshake(&self) -> bool {
        self.kind == "handshake" && matches!(self.detail, "RESUME" | "ENROLLMENT")
    }
}

fn events(path: &Path, clocks: &Alignment, mut visit: impl FnMut(Event<'_>)) -> Result<()> {
    io::rows(path, |row| {
        visit(Event {
            time: clocks.server_timestamp(io::numeric_text(row.get("ts_us")?)),
            duration: io::numeric_text(row.get("latency_us")?),
            kind: row.get("event_kind")?,
            detail: row.get("detail_code")?,
            device: row.get("device")?,
        });
        Ok(())
    })
}

#[cfg(test)]
mod tests;
