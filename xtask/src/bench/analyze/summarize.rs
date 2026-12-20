use std::{collections::HashMap, path::Path};

use serde::Serialize;
use serde_json::Value;
use snafu::OptionExt as _;

use super::{
    Bounds, DataError, HORIZON, InvalidSnafu, LIFECYCLE, LOGO, Ordered, Process, Request,
    percentile, processes, requests,
    time::{self, local_iso},
};
use window::{Report, Window};

use super::super::json;
mod window;

#[derive(Serialize)]
struct Distribution<T> {
    count: usize,
    #[serde(flatten)]
    percentiles: Ordered<Option<T>>,
    max: Option<T>,
}

impl<T: Copy + Default> Distribution<T> {
    // Empty minutes are the leading zeroes in the sorted logo distribution.
    fn ordered(values: &[T], points: [usize; 3], zeroes: usize) -> Self {
        let count = zeroes + values.len();
        let percentiles = points
            .into_iter()
            .map(|point| {
                let value = if zeroes == 0 {
                    percentile(values, point)
                } else {
                    let rank = (count * point).div_ceil(100);
                    Some(if rank <= zeroes {
                        T::default()
                    } else {
                        values[rank - zeroes - 1]
                    })
                };
                (format!("p{point}"), value)
            })
            .collect();
        Self {
            count,
            percentiles: Ordered(percentiles),
            max: values
                .last()
                .copied()
                .or_else(|| (zeroes > 0).then(T::default)),
        }
    }
}

#[derive(Serialize)]
struct Summary {
    timezone: &'static str,
    window_convention: &'static str,
    named_windows: Ordered<Interval>,
    analysis_cutoff: Option<String>,
    processes: Vec<ProcessReport>,
    windows: Ordered<Report>,
    reconnect_storms: Vec<Storm>,
}

#[derive(Serialize)]
struct Interval {
    start: String,
    end: String,
}

#[derive(Serialize)]
struct ProcessReport {
    #[serde(flatten)]
    lifecycle: Ordered<Value>,
    start_local: String,
    before_analysis_cutoff: bool,
    handler_wall_time_us: f64,
    handler_wall_time: Vec<WallTime>,
}

#[derive(Serialize)]
struct WallTime {
    route: String,
    duration_us: f64,
    share: f64,
}

#[derive(Serialize)]
struct Storm {
    process: String,
    before_analysis_cutoff: bool,
    horizon_seconds: usize,
    counts_per_second: Vec<u64>,
    delay_us: Distribution<f64>,
    peak_per_second: u64,
}

#[derive(Default)]
struct Activity {
    window: Window,
    delays: Vec<f64>,
    wall: Ordered<f64>,
}

impl Activity {
    fn add(&mut self, process: &mut Process, row: &Request<'_>) {
        self.window.add(row);
        if row.event == "completed" {
            self.wall.increment(row.route, row.duration);
            if let Some(delay) = process.record_reconnect(row) {
                self.delays.push(delay);
            }
        }
    }

    fn finish(
        mut self,
        process: Process,
        end: Option<f64>,
        summary: &mut Summary,
    ) -> Result<(), DataError> {
        let mut lifecycle = Vec::new();
        for (name, text) in process.fields.0 {
            let value = if LIFECYCLE[2..9].contains(&name.as_str()) {
                if text.is_empty() {
                    Value::Null
                } else {
                    Value::from(super::io::numeric_text(&text))
                }
            } else {
                Value::String(text)
            };
            lifecycle.push((name, value));
        }
        let before_analysis_cutoff = end.is_none_or(|cutoff| process.start < cutoff);
        // Preserve first-seen route order for floating-point addition, then sort for display.
        let total: f64 = self.wall.0.iter().map(|(_, duration)| duration).sum();
        self.wall.0.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let handler_wall_time = self
            .wall
            .0
            .into_iter()
            .map(|(route, duration_us)| WallTime {
                route,
                duration_us,
                share: if total == 0.0 {
                    0.0
                } else {
                    duration_us / total
                },
            })
            .collect();
        summary.processes.push(ProcessReport {
            lifecycle: Ordered(lifecycle),
            start_local: local_iso(process.start)?,
            before_analysis_cutoff,
            handler_wall_time_us: total,
            handler_wall_time,
        });
        summary
            .windows
            .0
            .push((process.name.clone(), self.window.finish(None)?));
        self.delays.sort_unstable_by(f64::total_cmp);
        summary.reconnect_storms.push(Storm {
            process: process.name,
            before_analysis_cutoff,
            horizon_seconds: HORIZON,
            peak_per_second: process.reconnect.iter().copied().max().unwrap_or_default(),
            counts_per_second: process.reconnect,
            delay_us: Distribution::ordered(&self.delays, [50, 90, 99], 0),
        });
        Ok(())
    }
}

pub(super) fn summarize(
    dataset: &Path,
    out: &Path,
    named: &[(String, Bounds)],
    analysis_end: Option<f64>,
) -> Result<(), DataError> {
    let mut processes: Vec<_> = processes(dataset)?
        .into_iter()
        .map(|process| (process, Activity::default()))
        .collect();
    let mut by_name: HashMap<_, _> = processes
        .iter_mut()
        .map(|(process, stats)| (process.name.clone(), (process, stats)))
        .collect();
    let mut all = Window::default();
    let mut windows: Vec<_> = named
        .iter()
        .map(|(name, bounds)| (name, *bounds, Window::default()))
        .collect();
    requests(dataset, |row| {
        let (process, activity) = by_name.get_mut(row.process).context(InvalidSnafu {
            reason: "Unknown request process",
        })?;
        all.add(row);
        activity.add(process, row);
        for (_, bounds, window) in &mut windows {
            if bounds.contains(row.timestamp) {
                window.add(row);
            }
        }
        Ok(())
    })?;
    let mut summary = Summary {
        timezone: "UTC+08:00",
        window_convention: "start inclusive, end exclusive",
        named_windows: Ordered(Vec::new()),
        analysis_cutoff: analysis_end.map(local_iso).transpose()?,
        processes: Vec::new(),
        windows: Ordered(vec![("all".to_owned(), all.finish(None)?)]),
        reconnect_storms: Vec::new(),
    };
    for (name, bounds, window) in windows {
        let interval = Interval {
            start: local_iso(bounds.start)?,
            end: local_iso(bounds.end)?,
        };
        summary.named_windows.0.push((name.clone(), interval));
        summary
            .windows
            .0
            .push((name.clone(), window.finish(Some(bounds))?));
    }
    for (process, stats) in processes {
        stats.finish(process, analysis_end, &mut summary)?;
    }
    json::write(out, &summary)
}
