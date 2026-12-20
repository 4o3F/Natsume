use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use snafu::OptionExt as _;

use super::{
    Bounds, DataError, Distribution, InvalidSnafu, LOGO, Ordered, Request,
    time::{HOUR, MINUTE, SECOND, bucket, bucket_iso},
};

#[derive(Default)]
pub(super) struct Window {
    bounds: Option<Bounds>,
    events: Ordered<u64>,
    counts: BTreeMap<Group, u64>,
    latencies: BTreeMap<(String, String), Vec<f64>>,
    logo_minutes: HashMap<i64, u64>,
    hours: BTreeMap<(i64, String), u64>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Group {
    event: String,
    route: String,
    method: String,
    status: String,
}

#[derive(Serialize)]
pub(super) struct Report {
    bounds_ts_us: Option<[f64; 2]>,
    events: Ordered<u64>,
    counts_by_route: Vec<Marginal>,
    counts_by_method: Vec<Marginal>,
    counts_by_status: Vec<Marginal>,
    completed_requests_per_second: Option<f64>,
    requests: Vec<RequestCount>,
    latency_us: Vec<Latency>,
    logo_requests_per_minute: Distribution<u64>,
    hourly_completed_requests: Vec<Hourly>,
}

#[derive(Serialize)]
struct Marginal {
    event: String,
    #[serde(flatten)]
    dimension: BTreeMap<&'static str, String>,
    count: u64,
    share: f64,
}

#[derive(Serialize)]
struct RequestCount {
    #[serde(flatten)]
    group: Group,
    count: u64,
    share: f64,
}

#[derive(Serialize)]
struct Latency {
    route: String,
    status: String,
    #[serde(flatten)]
    distribution: Distribution<f64>,
}

#[derive(Serialize)]
struct Hourly {
    hour: String,
    route: String,
    count: u64,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "JavaScript computes shares and rates using Number"
)]
fn numeric(value: u64) -> f64 {
    value as f64
}

fn total(events: &Ordered<u64>, event: &str) -> f64 {
    events
        .0
        .iter()
        .find(|(name, _)| name == event)
        .map_or(0.0, |(_, count)| numeric(*count))
}

impl Window {
    pub(super) fn add(&mut self, row: &Request<'_>) {
        let timestamp = row.timestamp;
        let end = timestamp + 1.0;
        let bounds = self.bounds.get_or_insert(Bounds {
            start: timestamp,
            end,
        });
        bounds.start = bounds.start.min(timestamp);
        bounds.end = bounds.end.max(end);
        self.events.increment(row.event, 1);
        let group = Group {
            event: row.event.to_owned(),
            route: row.route.to_owned(),
            method: row.method.to_owned(),
            status: row.status.to_owned(),
        };
        *self.counts.entry(group).or_default() += 1;
        if row.event != "completed" {
            return;
        }
        self.latencies
            .entry((row.route.to_owned(), row.status.to_owned()))
            .or_default()
            .push(row.duration);
        *self
            .hours
            .entry((bucket(timestamp, HOUR), row.route.to_owned()))
            .or_default() += 1;
        if row.route == LOGO {
            *self
                .logo_minutes
                .entry(bucket(timestamp, MINUTE))
                .or_default() += 1;
        }
    }

    fn marginal(&self, dimension: &'static str, field: fn(&Group) -> &str) -> Vec<Marginal> {
        let mut totals = BTreeMap::new();
        for (group, count) in &self.counts {
            *totals.entry((&group.event, field(group))).or_insert(0_u64) += count;
        }
        totals
            .into_iter()
            .map(|((event, value), count)| Marginal {
                event: event.clone(),
                dimension: BTreeMap::from([(dimension, value.to_owned())]),
                count,
                share: numeric(count) / total(&self.events, event),
            })
            .collect()
    }

    pub(super) fn finish(self, named: Option<Bounds>) -> Result<Report, DataError> {
        let bounds = named.or(self.bounds);
        let completed_requests_per_second = bounds.and_then(|Bounds { start, end }| {
            let seconds = (end - start) / SECOND;
            (seconds != 0.0).then(|| total(&self.events, "completed") / seconds)
        });
        let minutes = bounds
            .map_or(Some(0), |Bounds { start, end }| {
                bucket(end - 1.0, MINUTE)
                    .checked_sub(bucket(start, MINUTE))?
                    .checked_add(1)
            })
            .context(InvalidSnafu {
                reason: "Invalid minute range",
            })?;
        let empty = usize::try_from(minutes)
            .ok()
            .and_then(|length| length.checked_sub(self.logo_minutes.len()))
            .context(InvalidSnafu {
                reason: "Invalid minute range",
            })?;
        let counts_by_route = self.marginal("route", |group| &group.route);
        let counts_by_method = self.marginal("method", |group| &group.method);
        let counts_by_status = self.marginal("status", |group| &group.status);
        let requests = self
            .counts
            .into_iter()
            .map(|(group, count)| RequestCount {
                share: numeric(count) / total(&self.events, &group.event),
                group,
                count,
            })
            .collect();
        let latency_us = self
            .latencies
            .into_iter()
            .map(|((route, status), mut samples)| {
                samples.sort_unstable_by(f64::total_cmp);
                Latency {
                    route,
                    status,
                    distribution: Distribution::ordered(&samples, [50, 95, 99], 0),
                }
            })
            .collect();
        let mut logo: Vec<_> = self.logo_minutes.into_values().collect();
        logo.sort_unstable();
        let mut hourly_completed_requests = Vec::new();
        for ((hour, route), count) in self.hours {
            hourly_completed_requests.push(Hourly {
                hour: bucket_iso(hour, 3600)?,
                route,
                count,
            });
        }
        Ok(Report {
            bounds_ts_us: bounds.map(|Bounds { start, end }| [start, end]),
            events: self.events,
            counts_by_route,
            counts_by_method,
            counts_by_status,
            completed_requests_per_second,
            requests,
            latency_us,
            logo_requests_per_minute: Distribution::ordered(&logo, [1, 50, 99], empty),
            hourly_completed_requests,
        })
    }
}
