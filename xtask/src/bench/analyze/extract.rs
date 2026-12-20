use std::{collections::HashMap, fs, path::Path};

use serde::Deserialize;
use serde_json::Value;

use super::{
    DataError, InvalidSnafu, LIFECYCLE, Ordered,
    io::{self, Csv},
    number,
};

mod message;
mod systemd;

const REQUESTS: [&str; 11] = [
    "ts_us",
    "process",
    "level",
    "event",
    "method",
    "route",
    "status",
    "duration_us",
    "code",
    "cause",
    "actor",
];
const NOTES: [&str; 6] = ["ts_us", "process", "level", "event", "organization", "port"];

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "__REALTIME_TIMESTAMP", default = "undefined")]
    timestamp: Value,
    #[serde(rename = "SYSLOG_IDENTIFIER", default)]
    identifier: Value,
    #[serde(rename = "_BOOT_ID")]
    boot: Option<String>,
    #[serde(rename = "_PID", default = "undefined")]
    pid: Value,
    #[serde(rename = "MESSAGE", default)]
    message: Value,
}

// An absent property converts to NaN as a timestamp and "undefined" as a PID.
fn undefined() -> Value {
    Value::String("undefined".to_owned())
}

#[derive(PartialEq, Eq)]
enum EndReason {
    Unobserved,
    Graceful,
    Stopped,
    Deactivated,
    Failed,
    BootChanged,
    Replaced,
}

impl EndReason {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Unobserved => "log_end",
            Self::Graceful => "graceful",
            Self::Stopped => "stopped",
            Self::Deactivated => "deactivated",
            Self::Failed => "failed",
            Self::BootChanged => "boot_changed",
            Self::Replaced => "replaced_without_stop",
        }
    }
}

struct Process {
    name: String,
    boot: String,
    start: f64,
    first: f64,
    last: f64,
    stop: Option<f64>,
    reason: EndReason,
    resources: systemd::Resources,
}

impl Process {
    fn systemd(
        &mut self,
        parser: &systemd::Parser,
        text: &str,
        timestamp: f64,
    ) -> Result<(), DataError> {
        if text.contains("Consumed ") {
            self.resources = parser.consumed(text)?;
        } else if parser.stopped.is_match(text) {
            self.stop = Some(timestamp);
            if self.reason != EndReason::Graceful {
                self.reason = EndReason::Stopped;
            }
        } else if text.contains("Deactivated successfully") {
            if self.reason != EndReason::Graceful {
                self.reason = EndReason::Deactivated;
            }
        } else if text.contains("Main process exited") || text.contains("Failed with result") {
            self.stop = Some(timestamp);
            self.reason = EndReason::Failed;
        }
        Ok(())
    }

    fn write(&self, csv: &mut Csv) -> Result<(), DataError> {
        csv.row(&[
            &self.name,
            &self.boot,
            &number(self.start)?,
            &number(self.first)?,
            &number(self.last)?,
            &self.stop.map(number).transpose()?.unwrap_or_default(),
            &self.resources.cpu,
            &self.resources.wall,
            &self.resources.peak,
            self.reason.as_str(),
        ])
    }
}

type Aliases = HashMap<String, String>;

fn alias<'a>(table: &'a mut Aliases, key: &str, prefix: &str, width: usize) -> &'a str {
    let next = table.len() + 1;
    table
        .entry(key.to_owned())
        .or_insert_with(|| format!("{prefix}{next:0width$}"))
}

#[derive(Default)]
struct Processes {
    boots: Aliases,
    by_boot_pid: HashMap<(String, String), usize>,
    current: HashMap<String, usize>,
    pending: HashMap<String, f64>,
    ordered: Vec<Process>,
}

impl Processes {
    fn systemd(
        &mut self,
        parser: &systemd::Parser,
        boot: &str,
        text: &str,
        timestamp: f64,
    ) -> Result<(), DataError> {
        if parser.started.is_match(text) {
            self.pending.insert(boot.to_owned(), timestamp);
        }
        if let Some(&index) = self.current.get(boot) {
            self.ordered[index].systemd(parser, text, timestamp)?;
        }
        Ok(())
    }

    fn observe(&mut self, boot: String, pid: String, timestamp: f64) -> &mut Process {
        let index = *self
            .by_boot_pid
            .entry((boot.clone(), pid))
            .or_insert_with(|| {
                for (previous_boot, &index) in &self.current {
                    let previous = &mut self.ordered[index];
                    if previous.reason == EndReason::Unobserved {
                        previous.reason = if *previous_boot == boot {
                            EndReason::Replaced
                        } else {
                            EndReason::BootChanged
                        };
                    }
                }
                let index = self.ordered.len();
                self.ordered.push(Process {
                    name: format!("p{:02}", index + 1),
                    boot: alias(&mut self.boots, &boot, "b", 0).to_owned(),
                    start: self.pending.remove(&boot).unwrap_or(timestamp),
                    first: timestamp,
                    last: timestamp,
                    stop: None,
                    reason: EndReason::Unobserved,
                    resources: systemd::Resources::default(),
                });
                self.current.insert(boot, index);
                index
            });
        let process = &mut self.ordered[index];
        process.last = timestamp;
        process
    }
}

pub(super) fn extract(log: &Path, out: &Path) -> Result<Ordered<u64>, DataError> {
    fs::create_dir_all(out)?;
    let mut requests = Csv::open(&out.join("requests.csv.gz"), &REQUESTS)?;
    let mut notes = Csv::open(&out.join("notes.csv"), &NOTES)?;
    let mut processes = Processes::default();
    let mut actors = Aliases::new();
    let mut organizations = Aliases::new();
    let mut counts = Ordered::<u64>::default();
    let mut previous = -1.0;
    let messages = message::Parser::new()?;
    let systemd = systemd::Parser::new()?;
    let result = io::lines(log, false, |line| {
        let record: Record = serde_json::from_str(line)?;
        let timestamp = io::numeric_value(&record.timestamp);
        counts.increment("journal_records", 1);
        if timestamp < previous {
            return InvalidSnafu {
                reason: "Input must be in timestamp order for stable process aliases",
            }
            .fail();
        }
        previous = timestamp;
        let Some(identifier @ ("natsume-server" | "systemd")) = record.identifier.as_str() else {
            return Ok(());
        };
        let boot = record.boot.unwrap_or_default();
        let text = message::decode(&record.message)?;
        if identifier == "systemd" {
            return processes.systemd(&systemd, &boot, &text, timestamp);
        }
        let pid = match record.pid {
            Value::String(pid) => pid,
            value => serde_json_canonicalizer::to_string(&value)?,
        };
        let process = processes.observe(boot, pid, timestamp);
        let message = messages.parse(&text)?;
        if let Some(request) = messages.request(&message)? {
            let actor = if request.actor.is_empty() {
                ""
            } else {
                alias(&mut actors, request.actor, "operator-", 0)
            };
            requests.row(&[
                &number(timestamp)?,
                &process.name,
                request.level,
                request.event,
                request.method,
                request.route,
                request.status,
                request.duration,
                request.code,
                request.cause,
                actor,
            ])?;
            counts.increment(request.event, 1);
        } else {
            let (event, port) = message.note();
            let organization = message
                .field("organization_id")
                .map_or("", |id| alias(&mut organizations, id, "org-", 2));
            notes.row(&[
                &number(timestamp)?,
                &process.name,
                message.level.unwrap_or_default(),
                event,
                organization,
                port,
            ])?;
            counts.increment("notes", 1);
            if event == "shutdown_completed" {
                process.stop = Some(timestamp);
                process.reason = EndReason::Graceful;
            }
        }
        Ok(())
    });
    requests.finish()?;
    notes.finish()?;
    result?;
    let mut lifecycle = Csv::open(&out.join("lifecycle.csv"), &LIFECYCLE)?;
    for process in &processes.ordered {
        process.write(&mut lifecycle)?;
    }
    lifecycle.finish()?;
    counts.increment("processes", processes.ordered.len() as u64);
    counts.increment("actors", actors.len() as u64);
    Ok(counts)
}
