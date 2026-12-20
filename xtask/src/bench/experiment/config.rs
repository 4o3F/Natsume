use regex::Regex;
use serde::Serialize;
use snafu::{OptionExt as _, ensure};
use toml::{Table, Value};
use url::Url;

use super::{InvalidSnafu, Ordered, Result, ValidationSnafu};

#[derive(Serialize)]
pub(super) struct Hosts {
    pub server: String,
    pub loadgen: String,
    pub server_url: String,
    #[serde(skip)]
    pub port: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Restart,
    Export,
    Perf,
    Probe,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Graph {
    Fp,
    Dwarf,
}

#[derive(Serialize)]
pub(super) struct Action {
    pub at: u64,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_graph: Option<Graph>,
}

#[derive(Serialize)]
pub(super) struct Experiment {
    pub hosts: Hosts,
    pub name: String,
    pub date: String,
    pub version: String,
    pub devices: u64,
    pub scenario: String,
    pub steady_seconds: u64,
    pub warmup_seconds: u64,
    pub ramp_seconds: u64,
    pub sample_seconds: u64,
    pub logo_interval_seconds: u64,
    pub tabs: u64,
    pub baseline: String,
    pub fleet_baseline: String,
    pub seats: String,
    pub cold_etag: bool,
    pub require_active: bool,
    pub actions: Vec<Action>,
    pub panel_rates: Ordered<f64>,
}

fn hosts(raw: &Table) -> Result<Hosts> {
    let table = raw
        .get("hosts")
        .and_then(Value::as_table)
        .filter(|table| {
            table
                .keys()
                .all(|k| matches!(k.as_str(), "server" | "loadgen" | "server_url"))
        })
        .context(InvalidSnafu {
            reason: "Invalid hosts table",
        })?;
    let target =
        Regex::new(r"^[A-Za-z_][A-Za-z0-9_.-]*@[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?$")?;
    let host = |key: &str| {
        table
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| target.is_match(s))
            .with_context(|| ValidationSnafu {
                message: format!("Invalid hosts.{key}: expected user@hostname"),
            })
    };
    let server = host("server")?;
    let loadgen = host("loadgen")?;
    ensure!(
        server != loadgen,
        InvalidSnafu {
            reason: "Server and loadgen must differ"
        }
    );
    let server_url = table
        .get("server_url")
        .and_then(Value::as_str)
        .context(InvalidSnafu {
            reason: "Invalid hosts.server_url",
        })?;
    let url = Url::parse(server_url)?;
    ensure!(
        url.scheme() == "https" && url.origin().ascii_serialization() == server_url,
        InvalidSnafu {
            reason: "Invalid hosts.server_url: expected an HTTPS origin without credentials or path"
        }
    );
    Ok(Hosts {
        server: server.to_owned(),
        loadgen: loadgen.to_owned(),
        server_url: server_url.to_owned(),
        port: url.port().unwrap_or(443),
    })
}

pub(super) fn valid_date(value: &str) -> bool {
    value.len() == 10
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 4 | 7) {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Only nonnegative, integral JavaScript safe integers pass the range check"
)]
fn integer(value: &Value) -> Option<u64> {
    match value {
        Value::Integer(n) => u64::try_from(*n).ok().filter(|n| *n < 1 << 53),
        Value::Float(n) if (0.0..9_007_199_254_740_992.0).contains(n) && n.fract() == 0.0 => {
            Some(*n as u64)
        }
        _ => None,
    }
}

fn action(value: &Value, steady: u64) -> Result<Action> {
    let invalid = || InvalidSnafu {
        reason: "Invalid action",
    };
    let at = value
        .get("at")
        .and_then(integer)
        .filter(|at| *at < steady)
        .with_context(invalid)?;
    let kind = match value.get("kind").and_then(Value::as_str) {
        Some("restart") => Kind::Restart,
        Some("probe") => Kind::Probe,
        Some("export") => Kind::Export,
        Some("perf") => Kind::Perf,
        _ => return invalid().fail(),
    };
    let call_graph = match value.get("call_graph") {
        None => None,
        Some(Value::String(s)) if s == "fp" => Some(Graph::Fp),
        Some(Value::String(s)) if s == "dwarf" => Some(Graph::Dwarf),
        _ => {
            return InvalidSnafu {
                reason: "Invalid perf call graph",
            }
            .fail();
        }
    };
    let seconds = value.get("seconds").and_then(integer);
    ensure!(
        kind != Kind::Perf || seconds.is_some_and(|n| n > 0 && n <= steady - at),
        InvalidSnafu {
            reason: "Invalid perf duration"
        }
    );
    Ok(Action {
        at,
        kind,
        seconds,
        call_graph,
    })
}

fn panel_rates(raw: &Table) -> Result<Ordered<f64>> {
    let mut rates = Ordered::default();
    let Some(value) = raw.get("panel_rates") else {
        return Ok(rates);
    };
    let invalid = || InvalidSnafu {
        reason: "Invalid panel rate",
    };
    // Object.entries visits the indices of nonempty strings and arrays. Other scalars have no entries.
    let Some(table) = value.as_table() else {
        ensure!(
            value.as_array().is_none_or(Vec::is_empty) && value.as_str().is_none_or(str::is_empty),
            invalid()
        );
        return Ok(rates);
    };
    for (route, value) in table {
        let rate = match value {
            Value::Float(n) => *n,
            Value::Integer(n) => f64::from(i32::try_from(*n).ok().with_context(invalid)?),
            _ => return invalid().fail(),
        };
        ensure!(
            matches!(
                route.as_str(),
                "/accounts"
                    | "/bindings"
                    | "/devices"
                    | "/seats"
                    | "/session"
                    | "/organizations"
                    | "/provisioning-window"
                    | "/enrollment-reviews"
            ) && (rate == 0.0 || (0.0001..=60000.0).contains(&rate)),
            invalid()
        );
        rates.0.push((route.clone(), rate));
    }
    Ok(rates)
}

fn actions(raw: &Table, steady_seconds: u64) -> Result<Vec<Action>> {
    let Some(values) = raw.get("actions") else {
        return Ok(Vec::new());
    };
    if let Some(text) = values.as_str() {
        ensure!(
            text.is_empty(),
            InvalidSnafu {
                reason: "Invalid action"
            }
        );
        return Ok(Vec::new());
    }
    values
        .as_array()
        .context(InvalidSnafu {
            reason: "value.actions is not iterable",
        })?
        .iter()
        .map(|item| action(item, steady_seconds))
        .collect()
}

fn check_keys(raw: &Table) -> Result<()> {
    for key in raw.keys() {
        ensure!(
            matches!(
                key.as_str(),
                "name"
                    | "hosts"
                    | "date"
                    | "version"
                    | "devices"
                    | "scenario"
                    | "steady_seconds"
                    | "warmup_seconds"
                    | "ramp_seconds"
                    | "sample_seconds"
                    | "logo_interval_seconds"
                    | "tabs"
                    | "baseline"
                    | "fleet_baseline"
                    | "seats"
                    | "cold_etag"
                    | "require_active"
                    | "actions"
                    | "panel_rates"
            ),
            ValidationSnafu {
                message: format!("Unknown experiment key {}", key.escape_debug())
            }
        );
    }
    Ok(())
}

pub(super) fn parse(encoded: &str) -> Result<Experiment> {
    let raw: Table = toml::from_str(encoded)?;
    check_keys(&raw)?;
    let hosts = hosts(&raw)?;
    let invalid = |key: &str| ValidationSnafu {
        message: format!("Invalid {key}"),
    };
    let string = |key: &str, default: &str| {
        raw.get(key)
            .map_or(Some(default), Value::as_str)
            .map(str::to_owned)
            .with_context(|| invalid(key))
    };
    let label = |key: &str, default: &str| -> Result<String> {
        let text = string(key, default)?;
        ensure!(
            !text.is_empty()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
            invalid(key)
        );
        Ok(text)
    };
    let name = label("name", "")?;
    let scenario = label("scenario", "steady")?;
    let version = label("version", "v2.10.3")?;
    ensure!(
        version.as_bytes()[0].is_ascii_alphanumeric() && !version.contains('_'),
        invalid("version")
    );
    let date = string("date", "2026-11-03")?;
    ensure!(valid_date(&date), invalid("date"));
    let number = |key: &str, default| {
        raw.get(key)
            .map_or(Some(default), integer)
            .with_context(|| invalid(key))
    };
    let devices = number("devices", 418)?;
    let steady_seconds = number("steady_seconds", 600)?;
    let warmup_seconds = number("warmup_seconds", 120)?;
    let ramp_seconds = number("ramp_seconds", 5)?;
    let sample_seconds = number("sample_seconds", 5)?;
    let logo_interval_seconds = number("logo_interval_seconds", 60)?;
    let tabs = number("tabs", 2)?;
    ensure!(
        (1..=100_000).contains(&devices)
            && steady_seconds > 0
            && sample_seconds > 0
            && tabs <= 1000,
        InvalidSnafu {
            reason: "Invalid experiment size"
        }
    );
    let path = |key: &str, default: &str| -> Result<String> {
        let text = string(key, default)?;
        ensure!(
            !text.is_empty()
                && !text.starts_with('/')
                && !text.contains("..")
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b)),
            invalid(key)
        );
        Ok(text)
    };
    let baseline = path("baseline", "baseline.tar.gz")?;
    let fleet_baseline = path("fleet_baseline", "fleet-baseline")?;
    let seats = path("seats", "fixture-validated/seats.csv")?;
    let panel_rates = panel_rates(&raw)?;
    let actions = actions(&raw, steady_seconds)?;
    let boolean = |key: &str, default| {
        raw.get(key)
            .map_or(Some(default), Value::as_bool)
            .context(InvalidSnafu {
                reason: "Invalid boolean",
            })
    };
    Ok(Experiment {
        hosts,
        name,
        scenario,
        version,
        date,
        devices,
        steady_seconds,
        warmup_seconds,
        ramp_seconds,
        sample_seconds,
        logo_interval_seconds,
        tabs,
        baseline,
        fleet_baseline,
        seats,
        panel_rates,
        actions,
        cold_etag: boolean("cold_etag", false)?,
        require_active: boolean("require_active", true)?,
    })
}
