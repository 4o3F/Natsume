use std::{collections::HashMap, fmt::Write as _, fs, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use snafu::OptionExt as _;

use super::{
    Alignment, Intervals, InvalidSnafu, Latencies, Ordered, Result, SECOND, Stats, analyze, events,
    io, iso, json, optional, read, stats,
};

#[derive(Deserialize)]
struct Window {
    status: String,
    steady_start_epoch: f64,
    steady_end_epoch: f64,
    actions: Vec<RecordedAction>,
    #[serde(flatten)]
    clocks: Alignment,
}

impl Window {
    fn restart_time(&self) -> Result<Option<f64>> {
        let Some(action) = self.actions.iter().find(|a| a.kind == "restart") else {
            return Ok(None);
        };
        let before = action.before_ts_us.context(InvalidSnafu {
            reason: "Missing restart timestamp",
        })?;
        Ok(Some(before))
    }
}

#[derive(Deserialize)]
struct RecordedAction {
    kind: String,
    before_ts_us: Option<f64>,
}

#[derive(Deserialize)]
struct Analysis {
    processes: Vec<Process>,
}

#[derive(Deserialize)]
struct Process {
    start_ts_us: f64,
}

#[derive(Deserialize, Serialize)]
struct Storm {
    process: String,
    delay_us: Ordered<Value>,
    peak_per_second: u64,
}

#[derive(Deserialize)]
struct Reference {
    reconnect_storms: Vec<Storm>,
}

#[derive(Serialize)]
struct Bucket {
    second: u32,
    count: u64,
}

#[derive(Serialize)]
struct Burst {
    start_ts_us: f64,
    end_ts_us: f64,
    full_120_seconds_observed: bool,
    reconnect_us: Stats,
    application_handshake_count: u64,
    server_logo_latency_us: Ordered<Stats>,
    logo_latency_us: Ordered<Stats>,
    peak_logo_in_flight: i32,
    peak_server_logo_in_flight: i32,
    export_duration_us: Stats,
    server_export_duration_us: Stats,
    server_export_start_ts_us: Option<f64>,
    export_after_restart_seconds: Option<f64>,
    field: Vec<Storm>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    curve: Vec<Bucket>,
}

const HORIZON: u32 = 120;

fn reconnect_curve(reconnect: &[f64]) -> Vec<Bucket> {
    (0..HORIZON)
        .map(|second| {
            let range = f64::from(second) * SECOND..f64::from(second + 1) * SECOND;
            Bucket {
                second,
                count: reconnect
                    .iter()
                    .filter(|delay| range.contains(*delay))
                    .count() as u64,
            }
        })
        .collect()
}

fn burst(base: &Path, field: &Path) -> Result<Burst> {
    let window: Window = read(base.join("window.json"))?;
    let analysis: Analysis = read(base.join("analysis/summary.json"))?;
    let reference: Reference = read(field)?;
    let restart = window.restart_time()?;
    let start = if let Some(before) = restart {
        analysis
            .processes
            .iter()
            .find(|p| p.start_ts_us >= before)
            .context(InvalidSnafu {
                reason: "Missing process after restart",
            })?
            .start_ts_us
    } else {
        window.steady_start_epoch * SECOND
    };
    let end = start + f64::from(HORIZON) * SECOND;
    let mut reconnect = Vec::new();
    let mut server_logos = Latencies::default();
    let mut server_intervals = Intervals::default();
    let mut server_export = Vec::new();
    let mut export_start = None;
    io::rows(&base.join("analysis/requests.csv.gz"), |row| {
        let time = io::numeric_text(row.get("ts_us")?);
        if row.get("event")? != "completed" || !(start..end).contains(&time) {
            return Ok(());
        }
        let duration = io::numeric_text(row.get("duration_us")?);
        match row.get("route")? {
            analyze::CONTROL if row.get("status")? == "101" => reconnect.push(time - start),
            analyze::LOGO => {
                server_logos.add(row.get("status")?, duration);
                server_intervals.add(time, duration);
            }
            "/api/v2/exports/domjudge" => {
                server_export.push(duration);
                export_start = Some(time - duration);
            }
            _ => {}
        }
        Ok(())
    })?;
    let mut handshakes = HashMap::<String, u64>::new();
    let mut client_logos = Latencies::default();
    let mut client_intervals = Intervals::default();
    let mut client_export = Vec::new();
    let mut application_handshake_count = 0;
    let target = if restart.is_some() { 2 } else { 1 };
    for file in ["loadgen-events.csv.gz", "export-events.csv.gz"] {
        let path = base.join(file);
        if file == "export-events.csv.gz" && !path.try_exists()? {
            continue;
        }
        events(&path, &window.clocks, |event| {
            if event.handshake() {
                let phase = handshakes.entry(event.device.to_owned()).or_default();
                *phase += 1;
                if *phase == target {
                    application_handshake_count += 1;
                }
            }
            if event.time >= end {
                return;
            }
            if event.kind == "logo" && handshakes.get(event.device).is_some_and(|n| *n >= target) {
                client_logos.add(event.detail, event.duration);
                client_intervals.add(event.time, event.duration);
            }
            if event.kind == "operator_export" && event.time >= start {
                client_export.push(event.duration);
            }
        })?;
    }
    let curve = reconnect_curve(&reconnect);
    Ok(Burst {
        start_ts_us: start,
        end_ts_us: end,
        full_120_seconds_observed: window.status == "completed"
            && window.steady_end_epoch * SECOND >= end,
        reconnect_us: stats(reconnect),
        application_handshake_count,
        server_logo_latency_us: server_logos.finish(),
        logo_latency_us: client_logos.finish(),
        peak_logo_in_flight: client_intervals.peak(),
        peak_server_logo_in_flight: server_intervals.peak(),
        export_duration_us: stats(client_export),
        server_export_duration_us: stats(server_export),
        server_export_start_ts_us: export_start,
        export_after_restart_seconds: restart
            .zip(export_start)
            .map(|(before, t)| (t - before) / SECOND),
        field: reference
            .reconnect_storms
            .into_iter()
            .filter(|s| matches!(s.process.as_str(), "p05" | "p06"))
            .collect(),
        curve,
    })
}

pub(in crate::bench) fn compare(base: &Path, field: Option<&str>) -> Result<()> {
    let field = Path::new(field.unwrap_or("context/bench/data/xian-2026-http/summary.json"));
    let mut result = burst(base, field)?;
    json::write(&base.join("burst.json"), &result)?;
    let mut csv = String::from("second,count\n");
    for row in result.curve.drain(..) {
        let _ = writeln!(csv, "{},{}", row.second, row.count);
    }
    fs::write(base.join("reconnect-120s.csv"), csv)?;
    let path = base.join("summary.md");
    let summary = fs::read_to_string(&path)?;
    let prefix = summary
        .split_once("\nFirst 120 s")
        .map_or(summary.as_str(), |(text, _)| text);
    let r = &result.reconnect_us;
    let text = format!(
        "{prefix}\nFirst 120 s from {}: full window observed={}; {} HTTP control upgrades; p50/p99/max {}/{}/{} us. Successful application handshakes in this phase: {}. Field upgrades: p05 p50/p99/max 2.659/4.921/5.285 s; p06 5.315/9.976/17.315 s. Peak simultaneous logo requests: client {}, Server handler intervals {}. Per-status latencies and the second-by-second curve are in burst.json and reconnect-120s.csv. Server statistics use A's timestamps; client statistics use recorded clock corrections.\n",
        iso(result.start_ts_us)?,
        result.full_120_seconds_observed,
        r.count,
        optional(r.p50)?,
        optional(r.p99)?,
        optional(r.max)?,
        result.application_handshake_count,
        result.peak_logo_in_flight,
        result.peak_server_logo_in_flight
    );
    fs::write(path, text)?;
    tracing::info!(target: "bench_result", "{}", json::compact(&result)?);
    Ok(())
}
