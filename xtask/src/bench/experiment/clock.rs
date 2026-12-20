use std::{
    process::Stdio,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use snafu::{OptionExt as _, ensure};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use super::{Clock, Clocks, Experiment, InvalidSnafu, Result, SECOND, iso, remote::ssh};
use crate::bench::CommandSnafu;

fn sample(before: f64, stamp: f64, after: f64) -> Clock {
    let midpoint = before.midpoint(after);
    Clock {
        offset_us: stamp - midpoint,
        rtt_us: after - before,
        local_ts_us: Some(midpoint),
    }
}

fn best(samples: &[Clock]) -> Result<Clock> {
    samples
        .iter()
        .copied()
        .min_by(|a, b| a.rtt_us.total_cmp(&b.rtt_us))
        .context(InvalidSnafu {
            reason: "Clock probe ended",
        })
}

// Keep a single monotonic time origin across hosts and calibration rounds.
pub(super) struct LocalClock {
    epoch: f64,
    origin: Instant,
}

impl LocalClock {
    pub fn new() -> Result<Self> {
        let epoch = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
        Ok(Self {
            epoch,
            origin: Instant::now(),
        })
    }

    fn now(&self) -> f64 {
        (self.epoch + self.origin.elapsed().as_secs_f64()) * SECOND
    }

    pub async fn probe(&self, host: &str) -> Result<Clock> {
        let mut child = ssh(
            host,
            r#"printf "ready\n"; while read -r tick; do date +%s%6N; done"#,
        )
        .stdin(Stdio::piped())
        .spawn()?;
        let ended = || InvalidSnafu {
            reason: "Clock probe ended",
        };
        let mut input = child.stdin.take().with_context(ended)?;
        let output = child.stdout.take().with_context(ended)?;
        let mut lines = BufReader::new(output).lines();
        ensure!(
            lines.next_line().await?.with_context(ended)? == "ready",
            InvalidSnafu {
                reason: "Invalid clock probe"
            }
        );
        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let before = self.now();
            input.write_all(b"tick\n").await?;
            let stamp = lines
                .next_line()
                .await?
                .with_context(ended)?
                .parse::<f64>()?;
            let after = self.now();
            ensure!(
                stamp.is_finite(),
                InvalidSnafu {
                    reason: "Invalid clock probe"
                }
            );
            samples.push(sample(before, stamp, after));
        }
        drop(input);
        drop(lines);
        let status = child.wait().await?;
        ensure!(
            status.success(),
            CommandSnafu {
                program: "Clock probe",
                status
            }
        );
        best(&samples)
    }

    pub async fn both(&self, e: &Experiment) -> Result<Clocks> {
        let (server, loadgen) =
            tokio::try_join!(self.probe(&e.hosts.server), self.probe(&e.hosts.loadgen))?;
        Ok(Clocks { server, loadgen })
    }
}

#[derive(Serialize)]
pub(super) struct Schedule {
    #[serde(skip)]
    pub load_start_b: f64,
    pub steady_start_epoch: u64,
    pub steady_end_epoch: u64,
    pub steady_start: String,
    pub steady_end: String,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Server epoch seconds are converted to the same floating point microseconds as window.json"
)]
pub(super) fn micros(epoch: u64) -> f64 {
    epoch as f64 * SECOND
}

impl Schedule {
    pub fn new(now: u64, e: &Experiment, clocks: Clocks) -> Result<Self> {
        let load = now
            .checked_add(15)
            .filter(|s| *s < 1 << 53)
            .context(InvalidSnafu {
                reason: "Invalid experiment timestamp",
            })?;
        let start = load + e.ramp_seconds + e.warmup_seconds;
        let end = start + e.steady_seconds;
        Ok(Self {
            load_start_b: (micros(load) + clocks.difference()).round(),
            steady_start_epoch: start,
            steady_end_epoch: end,
            steady_start: iso(micros(start))?,
            steady_end: iso(micros(end))?,
        })
    }

    pub fn export_time(&self, at: u64, clocks: Clocks) -> f64 {
        (micros(self.steady_start_epoch + at) + clocks.loadgen.offset_us - clocks.server.offset_us)
            .round()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{config, tests::HOSTS};
    use super::*;

    #[test]
    fn minimum_round_trip_uses_first_tie_and_midpoint() -> Result<()> {
        let chosen = best(&[
            sample(10., 100., 20.),
            sample(100., 120., 103.),
            sample(150., 160., 154.),
            sample(210., 220., 213.),
            sample(230., 250., 270.),
        ])?;
        assert_eq!(chosen.local_ts_us, Some(101.5));
        assert!((chosen.offset_us - 18.5).abs() < f64::EPSILON);
        Ok(())
    }

    #[test]
    fn load_start_and_export_use_their_own_offsets() -> Result<()> {
        let e = config::parse(&format!("name='test'{HOSTS}"))?;
        let mut clocks = Clocks {
            server: sample(10., 16., 12.),
            loadgen: sample(10., 12., 13.),
        };
        let plan = Schedule::new(100, &e, clocks)?;
        assert_eq!(plan.steady_start_epoch, 240);
        assert_eq!(plan.steady_end_epoch, 840);
        assert!((plan.load_start_b - 114_999_996.).abs() < f64::EPSILON);
        clocks.loadgen = sample(10., 33., 12.);
        assert!((plan.export_time(7, clocks) - 247_000_017.).abs() < f64::EPSILON);
        Ok(())
    }
}
