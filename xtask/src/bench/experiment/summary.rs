use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs,
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use snafu::ensure;

use super::{
    Alignment, Intervals, InvalidSnafu, Latencies, Ordered, Result, SECOND, Stats, analyze, events,
    fixed, io, json, optional, read, stats,
};

#[derive(Deserialize)]
struct Settings {
    name: String,
    version: String,
    devices: u64,
    scenario: String,
    steady_seconds: f64,
    sample_seconds: f64,
}

#[derive(Deserialize)]
struct Window {
    experiment: Settings,
    status: String,
    steady_start_epoch: f64,
    steady_end_epoch: f64,
    steady_start: String,
    steady_end: String,
    #[serde(flatten)]
    clocks: Alignment,
}

#[derive(Serialize)]
struct Resources {
    cpu_user_percent: Stats,
    cpu_sys_percent: Stats,
    rss_bytes: Stats,
    cgroup_memory_current_bytes: Stats,
    cgroup_memory_peak_bytes: Stats,
    threads: Stats,
    open_fds: Stats,
    tcp_8443_established: Stats,
    cpu_total_percent: Stats,
}

#[derive(Serialize)]
struct ResourceSummary {
    resource_samples: u32,
    cpu_sampled_seconds: f64,
    resource: Resources,
}

fn resources(base: &Path, window: &Window, start: f64, end: f64) -> Result<ResourceSummary> {
    let mut columns: HashMap<String, Vec<f64>> = HashMap::new();
    let mut resource_samples = 0_u32;
    let mut seconds = 0.;
    let mut duration = 0.;
    let mut previous = None;
    io::rows(&base.join("resources.csv"), |row| {
        let fields: HashMap<_, _> = row
            .entries()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k, io::numeric_text(v)))
            .collect();
        let number = |key: &str| fields.get(key).copied().unwrap_or(f64::NAN);
        let ts = number("ts_us");
        let pid = number("pid");
        let ticks = number("user_ticks") + number("sys_ticks");
        if let Some((last, old_pid, old_ticks)) = previous {
            let overlap = ts.min(end) - start.max(last);
            if overlap > 0. && pid > 0. && pid.total_cmp(&old_pid).is_eq() {
                seconds +=
                    (ticks - old_ticks) / number("ticks_per_second") * (overlap / (ts - last));
                duration += overlap / SECOND;
            }
        }
        previous = Some((ts, pid, ticks));
        if (start..end).contains(&ts) {
            resource_samples += 1;
            if let Some(user) = fields.get("cpu_user_percent") {
                columns
                    .entry("cpu_total_percent".into())
                    .or_default()
                    .push(user + number("cpu_sys_percent"));
            }
            for (key, value) in fields {
                columns.entry(key.to_owned()).or_default().push(value);
            }
        }
        Ok(())
    })?;
    let settings = &window.experiment;
    ensure!(
        settings.sample_seconds > 0.,
        InvalidSnafu {
            reason: "Invalid sample_seconds"
        }
    );
    let minimum = (settings.steady_seconds / settings.sample_seconds * 0.9)
        .floor()
        .max(1.);
    ensure!(
        window.status != "completed" || f64::from(resource_samples) >= minimum,
        InvalidSnafu {
            reason: "Resource sample coverage below 90%"
        }
    );
    let mut column = |name: &str| stats(columns.remove(name).unwrap_or_default());
    let mut cpu_total_percent = column("cpu_total_percent");
    if duration > 0. {
        cpu_total_percent.mean = Some(seconds / duration * 100.);
    }
    Ok(ResourceSummary {
        resource_samples,
        cpu_sampled_seconds: duration,
        resource: Resources {
            cpu_user_percent: column("cpu_user_percent"),
            cpu_sys_percent: column("cpu_sys_percent"),
            rss_bytes: column("rss_bytes"),
            cgroup_memory_current_bytes: column("cgroup_memory_current_bytes"),
            cgroup_memory_peak_bytes: column("cgroup_memory_peak_bytes"),
            threads: column("threads"),
            open_fds: column("open_fds"),
            tcp_8443_established: column("tcp_8443_established"),
            cpu_total_percent,
        },
    })
}

#[derive(Serialize)]
struct Handshake {
    device: String,
    ts_us: f64,
}

#[derive(Serialize)]
struct Active {
    ts_us: f64,
    active: usize,
}

#[derive(Serialize)]
struct Metrics {
    status: String,
    #[serde(flatten)]
    samples: ResourceSummary,
    active: Stats,
    disconnects: u64,
    active_disconnects: u64,
    reconnect_successes: u64,
    connection_failures: u64,
    connection_refused: u64,
    connection_timeouts: u64,
    errors: Ordered<u64>,
    event_counts: Ordered<u64>,
    latency_us: Ordered<Stats>,
    max_logo_in_flight: i32,
    dropped_events: u64,
    handshakes: Vec<Handshake>,
    active_series: Vec<Active>,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "The fleet is limited to 100000 devices"
)]
fn active_stats(series: &[Active], start: f64, end: f64, step: f64) -> Result<Stats> {
    let mut changes = series.iter().peekable();
    let mut active = 0;
    let mut time = start;
    let mut samples = Vec::new();
    while time < end {
        while let Some(change) = changes.next_if(|entry| entry.ts_us <= time) {
            active = change.active;
        }
        samples.push(active as f64);
        ensure!(
            time + step > time,
            InvalidSnafu {
                reason: "Invalid sample_seconds"
            }
        );
        time += step;
    }
    Ok(stats(samples))
}

fn transport_error(code: &str) -> bool {
    matches!(
        code,
        "TIMEOUT"
            | "TCP_REFUSED"
            | "TCP_RESET"
            | "TLS_EOF"
            | "HTTPS_TIMEOUT"
            | "HTTPS_CONNECT"
            | "HTTPS"
            | "TRANSPORT"
            | "TLS_HANDSHAKE"
    )
}

#[derive(Deserialize)]
struct Manifest {
    dropped_events: u64,
}

fn metrics(base: &Path, window: &Window) -> Result<Metrics> {
    let start = window.steady_start_epoch * SECOND;
    let end = window.steady_end_epoch * SECOND;
    let samples = resources(base, window, start, end)?;
    let mut connected = HashSet::new();
    let mut active = HashSet::new();
    let mut active_series = Vec::new();
    let mut handshakes = Vec::new();
    let mut intervals = Intervals::default();
    let mut groups = Latencies::default();
    let mut errors = Ordered::default();
    let mut event_counts = Ordered::default();
    let mut disconnects = 0;
    let mut active_disconnects = 0;
    let mut reconnect_successes = 0;
    events(
        &base.join("loadgen-events.csv.gz"),
        &window.clocks,
        |event| {
            let ts_us = event.time;
            let steady = (start..end).contains(&ts_us);
            if event.handshake() {
                if !connected.insert(event.device.to_owned()) && steady {
                    reconnect_successes += 1;
                }
                active.insert(event.device.to_owned());
                handshakes.push(Handshake {
                    device: event.device.to_owned(),
                    ts_us,
                });
                active_series.push(Active {
                    ts_us,
                    active: active.len(),
                });
            } else if event.kind == "disconnect" {
                let was_active = active.remove(event.device);
                active_series.push(Active {
                    ts_us,
                    active: active.len(),
                });
                if steady {
                    disconnects += 1;
                    active_disconnects += u64::from(was_active);
                }
            }
            if !steady {
                return;
            }
            let key = format!("{}:{}", event.kind, event.detail);
            event_counts.increment(&key, 1);
            if transport_error(event.detail) {
                errors.increment(&key, 1);
            }
            if event.kind == "logo" || event.kind.starts_with("operator_") {
                groups.add(&key, event.duration);
            }
            if event.kind == "logo" {
                intervals.add(ts_us, event.duration);
            }
        },
    )?;
    let manifest: Manifest = read(base.join("loadgen-run.json"))?;
    let count = |key: &str| {
        event_counts
            .0
            .iter()
            .find(|(name, _)| name == key)
            .map_or(0, |(_, n)| *n)
    };
    Ok(Metrics {
        status: window.status.clone(),
        samples,
        active: active_stats(
            &active_series,
            start,
            end,
            window.experiment.sample_seconds * SECOND,
        )?,
        disconnects,
        active_disconnects,
        reconnect_successes,
        connection_failures: event_counts
            .0
            .iter()
            .filter(|(key, _)| key.starts_with("tcp_tls:") && key != "tcp_tls:OK")
            .map(|(_, count)| count)
            .sum(),
        connection_refused: count("tcp_tls:TCP_REFUSED"),
        connection_timeouts: count("tcp_tls:TIMEOUT"),
        errors,
        event_counts,
        latency_us: groups.finish(),
        max_logo_in_flight: intervals.peak(),
        dropped_events: manifest.dropped_events,
        handshakes,
        active_series,
    })
}

#[derive(Serialize, Default, PartialEq, Eq)]
struct Counts {
    completed: u64,
    rejected: u64,
}

#[derive(Deserialize)]
struct Analysis {
    named_windows: Option<Ordered<Ordered<Value>>>,
}

#[derive(Serialize)]
struct Completeness {
    #[serde(rename = "rawCounts")]
    raw_counts: Counts,
    extracted: Counts,
    #[serde(skip_serializing_if = "Option::is_none")]
    windows: Option<Ordered<Ordered<Value>>>,
}

fn check_extraction(base: &Path, analysis: Analysis) -> Result<()> {
    let mut raw_counts = Counts::default();
    io::lines(&base.join("raw/natsume-bench.jsonl"), false, |line| {
        #[derive(Deserialize)]
        struct Record {
            #[serde(default, rename = "MESSAGE")]
            message: Value,
        }
        let row: Record = serde_json::from_str(line)?;
        let message = match row.message {
            Value::Array(bytes) => io::decode_bytes(&bytes),
            Value::String(text) => text,
            _ => String::new(),
        };
        raw_counts.completed += u64::from(message.contains("HTTP request completed"));
        raw_counts.rejected += u64::from(message.contains("HTTP request rejected"));
        Ok(())
    })?;
    let mut extracted = Counts::default();
    io::rows(&base.join("analysis/requests.csv.gz"), |row| {
        match row.get("event")? {
            "completed" => extracted.completed += 1,
            "rejected" => extracted.rejected += 1,
            _ => {}
        }
        Ok(())
    })?;
    ensure!(
        raw_counts == extracted,
        InvalidSnafu {
            reason: "Journal extraction count mismatch"
        }
    );
    json::write(
        &base.join("analysis-completeness.json"),
        &Completeness {
            raw_counts,
            extracted,
            windows: analysis.named_windows,
        },
    )
}

fn markdown(window: &Window, m: &Metrics) -> Result<String> {
    let e = &window.experiment;
    let resource = &m.samples.resource;
    let range = |s: &Stats| -> Result<String> {
        Ok(format!(
            "{} / {} / {}",
            optional(s.min)?,
            optional(s.p50)?,
            optional(s.max)?
        ))
    };
    let cpu = resource
        .cpu_total_percent
        .mean
        .map_or_else(|| "null".to_owned(), |v| fixed(v, 3));
    let rss = fixed(resource.rss_bytes.max.unwrap_or_default() / 1_048_576., 3);
    let errors = m.errors.0.iter().map(|(_, count)| count).sum::<u64>();
    let mut text = format!(
        "# {}\n\nServer {}; N={}; scenario={}; status={}. Measurement {} / {}.\n\n\
        | Metric | Value |\n| --- | ---: |\n\
        | Active min / p50 / max | {} |\n\
        | Established TCP min / p50 / max | {} |\n\
        | CPU mean, one core = 100% | {cpu}% |\n\
        | RSS max MiB | {rss} |\n\
        | Disconnects | {} |\n\
        | Transport errors | {errors} |\n\
        | Dropped events | {} |\n\
        | Max concurrent logo requests, client intervals | {} |\n\n\
        | Loadgen event:status | Count | p50 ms | p95 ms | p99 ms | max ms |\n\
        | --- | ---: | ---: | ---: | ---: | ---: |\n",
        e.name,
        e.version,
        e.devices,
        e.scenario,
        m.status,
        window.steady_start,
        window.steady_end,
        range(&m.active)?,
        range(&resource.tcp_8443_established)?,
        m.disconnects,
        m.dropped_events,
        m.max_logo_in_flight
    );
    let ms = |v: Option<f64>| fixed(v.unwrap_or_default() / 1000., 3);
    for (key, latency) in &m.latency_us.0 {
        let _ = writeln!(
            text,
            "| {key} | {} | {} | {} | {} | {} |",
            latency.count,
            ms(latency.p50),
            ms(latency.p95),
            ms(latency.p99),
            ms(latency.max)
        );
    }
    text.push_str("\nServer handler timings are in analysis/summary.json; loadgen timings include transport and complete response reads. CPU values use process tick deltas for intervals with the same PID. Active counts track successful application handshakes and disconnect events. Request concurrency reconstructs client start/end intervals; image_work waiting is inferred from handler latency and concurrency.\n\nTransport errors: `");
    text.push_str(&json::compact(&m.errors)?);
    text.push_str("`.\n\nRaw data: raw/natsume-bench.jsonl, resources.csv, loadgen-events.csv.gz, loadgen-run.json, loadgen.log. Analysis commands: cargo xtask bench analyze extract, summarize (--window steady), series (--series-range); parameters are in experiment.toml and window.json.\n");
    Ok(text)
}

pub(in crate::bench) fn summary(base: &Path) -> Result<()> {
    let window: Window = read(base.join("window.json"))?;
    let metrics = metrics(base, &window)?;
    let analysis: Analysis = read(base.join("analysis/summary.json"))?;
    json::write(&base.join("metrics.json"), &metrics)?;
    let mut csv = String::from("ts_us,active\n");
    for row in &metrics.active_series {
        csv.push_str(&analyze::number(row.ts_us)?);
        csv.push(',');
        csv.push_str(&row.active.to_string());
        csv.push('\n');
    }
    fs::write(base.join("active.csv"), csv)?;
    check_extraction(base, analysis)?;
    fs::write(base.join("summary.md"), markdown(&window, &metrics)?)?;
    Ok(())
}
