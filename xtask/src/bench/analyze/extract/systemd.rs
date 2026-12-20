use regex::Regex;
use snafu::{OptionExt as _, ensure};

use super::{DataError, InvalidSnafu, io, number};

pub(super) struct Parser {
    pub(super) started: Regex,
    pub(super) stopped: Regex,
    resources: Regex,
    duration: Regex,
}

#[derive(Default)]
pub(super) struct Resources {
    pub(super) cpu: String,
    pub(super) wall: String,
    pub(super) peak: String,
}

impl Parser {
    pub(super) fn new() -> Result<Self, DataError> {
        Ok(Self {
            started: Regex::new(r"(?-u:\bStarted\b)")?,
            stopped: Regex::new(r"(?-u:\bStopped\b)")?,
            resources: Regex::new(
                r"Consumed ([^\r\n\u2028\u2029]+?) CPU time(?: over ([^\r\n\u2028\u2029]+?) wall clock time)?(?:, ([0-9.]+)([KMGTPE]?)(?:i?B)? memory peak)?\.",
            )?,
            duration: Regex::new(r"([0-9]+(?:\.[0-9]+)?)(min|ms|us|w|d|h|s)")?,
        })
    }

    fn seconds(&self, value: &str) -> Result<f64, DataError> {
        let invalid = || InvalidSnafu {
            reason: "Unsupported systemd duration",
        };
        let mut end = 0;
        let mut total = 0.0;
        for part in self.duration.captures_iter(value) {
            let (matched, [amount, unit]) = part.extract();
            let start = part.get(0).context(invalid())?.start();
            ensure!(io::trim(&value[end..start]).is_empty(), invalid());
            end = start + matched.len();
            let multiplier = match unit {
                "w" => 604_800.0,
                "d" => 86_400.0,
                "h" => 3600.0,
                "min" => 60.0,
                "ms" => 0.001,
                "us" => 0.000_001,
                _ => 1.0,
            };
            total += amount.parse::<f64>()? * multiplier;
        }
        ensure!(end > 0 && io::trim(&value[end..]).is_empty(), invalid());
        Ok((total * 1e6).round_ties_even() / 1e6)
    }

    fn seconds_cell(&self, value: &str) -> Result<String, DataError> {
        let seconds = self.seconds(value)?;
        let mut cell = number(seconds)?;
        if seconds.fract() == 0.0 {
            cell.push_str(".0");
        }
        Ok(cell)
    }

    pub(super) fn consumed(&self, text: &str) -> Result<Resources, DataError> {
        let captures = self.resources.captures(text).context(InvalidSnafu {
            reason: "Unsupported systemd Consumed record",
        })?;
        let cpu = self.seconds_cell(&captures[1])?;
        let wall = captures
            .get(2)
            .map(|value| self.seconds_cell(value.as_str()))
            .transpose()?
            .unwrap_or_default();
        let peak = if let Some(amount) = captures.get(3) {
            let unit = match &captures[4] {
                "K" => 1,
                "M" => 2,
                "G" => 3,
                "T" => 4,
                "P" => 5,
                "E" => 6,
                _ => 0,
            };
            let bytes = amount.as_str().parse::<f64>().unwrap_or(f64::NAN) * 1024.0_f64.powi(unit);
            number(bytes.round_ties_even())?
        } else {
            String::new()
        };
        Ok(Resources { cpu, wall, peak })
    }
}

#[cfg(test)]
mod tests {
    use super::{DataError, Parser, number};

    #[test]
    fn consumed_units_optional_fields_and_ties_to_even() -> Result<(), DataError> {
        let parser = Parser::new()?;
        let data = parser.consumed(
            "Consumed 7h 10min 1.293s CPU time over 2min 18.034s wall clock time, 696.2M memory peak.",
        )?;
        assert_eq!(data.cpu, "25801.293");
        assert_eq!(data.wall, "138.034");
        assert_eq!(data.peak, number((696.2_f64 * 1024.0_f64.powi(2)).round())?);
        assert_eq!(number(parser.seconds("1w 1d 13min 6.521s")?)?, "691986.521");
        assert_eq!(number(parser.seconds("1ms 2us")?)?, "0.001002");
        let minimal = parser.consumed("Consumed 15.571s CPU time.")?;
        assert_eq!(minimal.wall, "");
        assert_eq!(minimal.peak, "");
        for (value, result) in [("2.5B", "2"), ("3.5B", "4"), ("1.5KiB", "1536")] {
            let data = parser.consumed(&format!("Consumed 1s CPU time, {value} memory peak."))?;
            assert_eq!(data.cpu, "1.0");
            assert_eq!(data.peak, result);
        }
        assert!(parser.seconds("1fortnight").is_err());
        assert!(parser.seconds("1s stray 2s").is_err());
        assert!(parser.consumed("Consumed unsupported").is_err());
        Ok(())
    }
}
