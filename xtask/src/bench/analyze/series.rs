use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::Path,
};

use snafu::OptionExt as _;

use super::{
    Bounds, DataError, InvalidSnafu, LOGO,
    io::Csv,
    number, percentile, processes, requests,
    time::{MINUTE, bucket, bucket_iso},
};

pub(super) fn series(dataset: &Path, out: &Path, range: Bounds) -> Result<(), DataError> {
    fs::create_dir_all(out)?;
    let mut processes = processes(dataset)?;
    let mut by_name: HashMap<_, _> = processes
        .iter_mut()
        .map(|process| (process.name.clone(), process))
        .collect();
    let mut minutes = BTreeMap::new();
    let mut latencies = BTreeMap::<_, Vec<f64>>::new();
    requests(dataset, |row| {
        if row.event != "completed" {
            return Ok(());
        }
        if range.contains(row.timestamp) {
            *minutes
                .entry((bucket(row.timestamp, MINUTE), row.route.to_owned()))
                .or_insert(0_u64) += 1;
        }
        if let Some(process) = by_name.get_mut(row.process) {
            process.record_reconnect(row);
        }
        if (row.route == LOGO && row.status == "304") || row.route == "/api/v2/devices" {
            latencies
                .entry((row.route.to_owned(), row.status.to_owned()))
                .or_default()
                .push(row.duration);
        }
        Ok(())
    })?;

    let mut writer = Csv::open(
        &out.join("minute_routes.csv"),
        &["minute", "route", "count"],
    )?;
    for ((minute, route), count) in minutes {
        writer.row(&[&bucket_iso(minute, 60)?, &route, &count.to_string()])?;
    }
    writer.finish()?;

    let mut writer = Csv::open(&out.join("reconnect.csv"), &["process", "second", "count"])?;
    for process in processes {
        for (second, count) in process.reconnect.iter().enumerate() {
            writer.row(&[&process.name, &second.to_string(), &count.to_string()])?;
        }
    }
    writer.finish()?;

    let mut writer = Csv::open(
        &out.join("latency_cdf.csv"),
        &["route", "status", "quantile", "duration_us", "sample_count"],
    )?;
    for ((route, status), mut values) in latencies {
        values.sort_unstable_by(f64::total_cmp);
        let count = values.len().to_string();
        for point in 0_u32..=100 {
            let quantile = match point {
                0 => "0.0".to_owned(),
                100 => "1.0".to_owned(),
                _ => number(f64::from(point) / 100.0)?,
            };
            let duration = percentile(&values, point as usize).context(InvalidSnafu {
                reason: "Missing latency sample",
            })?;
            writer.row(&[&route, &status, &quantile, &number(duration)?, &count])?;
        }
    }
    writer.finish()
}
