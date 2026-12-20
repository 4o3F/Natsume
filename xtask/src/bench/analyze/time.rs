use chrono::DateTime;
use regex::Regex;
use snafu::{OptionExt as _, ResultExt as _, ensure};

use super::{AnalysisSnafu, DataError, Error, InvalidSnafu, OptionSnafu, TimestampSnafu, number};

pub(super) const SECOND: f64 = 1_000_000.0;
pub(super) const MINUTE: f64 = 60.0 * SECOND;
pub(super) const HOUR: f64 = 60.0 * MINUTE;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Bounds {
    pub(super) start: f64,
    pub(super) end: f64,
}

impl Bounds {
    pub(super) fn contains(self, timestamp: f64) -> bool {
        (self.start..self.end).contains(&timestamp)
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "Floor assigns each timestamp to an integer bucket"
)]
pub(super) fn bucket(timestamp: f64, unit: f64) -> i64 {
    (timestamp / unit).floor() as i64
}

#[expect(
    clippy::cast_precision_loss,
    reason = "CLI timestamps are checked against the JavaScript safe integer range"
)]
pub(super) fn timestamp(value: &str) -> Result<f64, Error> {
    let invalid = || OptionSnafu {
        message: format!(
            "Invalid timestamp \"{value}\": expected ISO 8601 with Z or ±HH:MM offset and at most six fractional digits"
        ),
    };
    let pattern = Regex::new(r"^([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2})(:[0-5][0-9](?:\.[0-9]{1,6})?)?(Z|[+-][0-9]{2}:[0-5][0-9])$")
        .map_err(DataError::from).context(AnalysisSnafu)?;
    let parts = pattern.captures(value).with_context(invalid)?;
    let seconds = parts.get(2).map_or(":00", |part| part.as_str());
    let full = format!("{}{seconds}{}", &parts[1], &parts[3]);
    let micros = DateTime::parse_from_rfc3339(&full)
        .context(TimestampSnafu { value })?
        .timestamp_micros();
    ensure!(micros.unsigned_abs() < 1 << 53, invalid());
    Ok(micros as f64)
}

pub(super) fn interval(value: &str) -> Result<Bounds, Error> {
    let (start, end) = value
        .split_once('/')
        .filter(|(_, end)| !end.contains('/'))
        .with_context(|| OptionSnafu {
            message: format!("Invalid interval \"{value}\": expected <start>/<end>"),
        })?;
    let bounds = Bounds {
        start: timestamp(start)?,
        end: timestamp(end)?,
    };
    ensure!(
        bounds.start < bounds.end,
        OptionSnafu {
            message: format!("Invalid interval \"{value}\": start must be before end")
        }
    );
    Ok(bounds)
}

pub(super) fn local_iso(timestamp: f64) -> Result<String, DataError> {
    ensure!(
        timestamp.is_finite(),
        InvalidSnafu {
            reason: "Invalid dataset date"
        }
    );
    let iso = local_seconds(bucket(timestamp, SECOND))?;
    let fraction = timestamp % SECOND;
    if fraction == 0.0 {
        Ok(format!("{iso}+08:00"))
    } else {
        // String.padStart also pads before the sign for pre-epoch fractions.
        Ok(format!("{iso}.{:0>6}+08:00", number(fraction)?))
    }
}

pub(super) fn bucket_iso(index: i64, seconds: i64) -> Result<String, DataError> {
    let start = index.checked_mul(seconds).context(InvalidSnafu {
        reason: "Invalid time bucket",
    })?;
    Ok(format!("{}+08:00", local_seconds(start)?))
}

fn local_seconds(seconds: i64) -> Result<String, DataError> {
    let date = seconds
        .checked_add(8 * 3600)
        .and_then(DateTime::from_timestamp_secs)
        .context(InvalidSnafu {
            reason: "Invalid dataset date",
        })?;
    Ok(date.format("%Y-%m-%dT%H:%M:%S").to_string())
}
