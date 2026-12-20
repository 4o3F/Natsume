use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Serialize;
use snafu::{OptionExt as _, ResultExt as _, ensure};

use crate::bench::RunFailedSnafu;

use super::{
    Clocks, Experiment, Graph, INPUT, InvalidSnafu, Kind, RESULTS, Result, ValidationSnafu,
    actions::{self, Record},
    analyze,
    clock::{self, LocalClock, Schedule},
    config, io, json, quote,
    remote::{block_on, collect, interruptible, remote},
    summary,
};

pub(super) struct Paths {
    pub server: String,
    pub loadgen: String,
    local: PathBuf,
}

impl Paths {
    fn new(e: &Experiment) -> Self {
        Self {
            server: format!("/srv/natsume-bench/{}/runs/{}", e.version, e.name),
            loadgen: format!("{INPUT}/experiments/{}", e.name),
            local: Path::new(RESULTS).join(format!("{}-{}", e.date, e.name)),
        }
    }

    fn start(&self, e: &Experiment, encoded: &str) -> Result<()> {
        fs::create_dir(&self.local)?;
        fs::create_dir(self.local.join("raw"))?;
        fs::write(
            self.local.join("summary.md"),
            format!("# {}\n\nExperiment starting.\n", e.name),
        )?;
        fs::write(self.local.join("experiment.toml"), encoded)?;
        Ok(())
    }
}

#[derive(PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Starting,
    Running,
    Completed,
    Failed,
}

#[derive(Serialize)]
struct State<'a> {
    status: Status,
    experiment: &'a Experiment,
    actions: Vec<Record<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clock_start: Option<Clocks>,
    #[serde(rename = "clock_B_minus_A_us", skip_serializing_if = "Option::is_none")]
    offset: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    export_since_epoch: Option<u64>,
    #[serde(flatten)]
    schedule: Option<Schedule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clock_end: Option<Clocks>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cleanup_errors: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    export_until_epoch: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    collection_error: bool,
}

impl<'a> State<'a> {
    fn new(experiment: &'a Experiment) -> Self {
        Self {
            status: Status::Starting,
            experiment,
            actions: Vec::new(),
            clock_start: None,
            offset: None,
            export_since_epoch: None,
            schedule: None,
            clock_end: None,
            error: None,
            cleanup_errors: None,
            export_until_epoch: None,
            collection_error: false,
        }
    }

    fn save(&self, paths: &Paths) -> Result<()> {
        json::write(&paths.local.join("window.json"), self)
    }

    async fn measure(&mut self, paths: &Paths) -> Result<()> {
        let e = self.experiment;
        let clock = LocalClock::new()?;
        let clocks = clock.both(e).await?;
        self.clock_start = Some(clocks);
        self.offset = Some(clocks.difference());
        self.save(paths)?;
        preflight(e, paths).await?;
        self.export_since_epoch = Some(epoch(e).await?);
        restore(e, paths).await?;
        self.schedule = Some(Schedule::new(epoch(e).await?, e, clocks)?);
        let plan = self.schedule.as_ref().context(InvalidSnafu {
            reason: "Missing measurement window",
        })?;
        ensure!(
            e.actions.iter().filter(|a| a.kind == Kind::Export).count() <= 1,
            InvalidSnafu {
                reason: "One export per experiment is supported"
            }
        );
        actions::launch(e, paths, plan).await?;
        self.status = Status::Running;
        self.save(paths)?;
        tracing::info!(target: "bench_result", "{}: measurement {} / {}", e.name, plan.steady_start, plan.steady_end);
        let mut pending: Vec<_> = e
            .actions
            .iter()
            .filter(|a| a.kind != Kind::Restart)
            .collect();
        pending.sort_by_key(|action| actions::due(action, plan));
        let mut pending = pending.into_iter().peekable();
        let mut checked = false;
        loop {
            let now = epoch(e).await?;
            if !checked && now >= plan.steady_start_epoch - 10 {
                if e.require_active {
                    let log = remote(
                        &e.hosts.loadgen,
                        &format!(
                            "tail -n 3 {}",
                            quote(&format!("{}/loadgen.log", paths.loadgen))
                        ),
                    )
                    .await?;
                    ensure!(
                        log.contains(&format!("connected={} devices={}", e.devices, e.devices)),
                        InvalidSnafu {
                            reason: "Fleet not fully Active before measurement"
                        }
                    );
                }
                check_sampler(e).await?;
                checked = true;
            }
            while let Some(action) = pending.next_if(|a| now >= actions::due(a, plan)) {
                self.actions
                    .push(actions::trigger(action, e, paths, plan, &clock).await?);
                self.save(paths)?;
            }
            if now >= plan.steady_end_epoch {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        check_sampler(e).await?;
        self.clock_end = Some(Clocks {
            server: clock.probe(&e.hosts.server).await?,
            loadgen: clock.probe(&e.hosts.loadgen).await?,
        });
        self.status = Status::Completed;
        Ok(())
    }

    async fn collect_restarts(&mut self, paths: &Paths) -> Result<()> {
        let e = self.experiment;
        let server = &e.hosts.server;
        let run = &paths.server;
        let restarts = e.actions.iter().filter(|a| a.kind == Kind::Restart).count();
        if restarts > 0 {
            let csv = paths.local.join("actions.csv");
            collect(server, &format!("sudo -n cat {run}/actions.csv"), &csv).await?;
            let mut completed = 0;
            io::rows(&csv, |row| {
                if row.get("kind")? == "restart" {
                    self.actions.push(Record::Restart {
                        kind: Kind::Restart,
                        planned_ts_us: row.get("planned_ts_us")?.parse()?,
                        before_ts_us: row.get("before_ts_us")?.parse()?,
                        after_ts_us: row.get("after_ts_us")?.parse()?,
                    });
                    completed += 1;
                }
                Ok(())
            })?;
            if completed != restarts {
                self.status = Status::Failed;
                self.error = Some("Restart action did not complete".to_owned());
            }
        }
        Ok(())
    }

    async fn finish(&mut self, paths: &Paths) -> Result<()> {
        let e = self.experiment;
        let server = &e.hosts.server;
        let loadgen = &e.hosts.loadgen;
        let (stop_load, stop_server) = tokio::join!(
            remote(
                loadgen,
                r#"for unit in natsume-experiment-loadgen natsume-experiment-probe natsume-experiment-export; do if test "$(systemctl show "$unit" -p LoadState --value)" = loaded; then sudo -n systemctl stop "$unit"; fi; done"#
            ),
            remote(
                server,
                r#"for unit in natsume-experiment-actions natsume-bench natsume-experiment-sampler natsume-experiment-perf; do if test "$(systemctl show "$unit" -p LoadState --value)" = loaded; then sudo -n systemctl stop "$unit"; fi; done"#
            )
        );
        self.cleanup_errors = Some(
            [stop_load, stop_server]
                .into_iter()
                .filter_map(|result| result.err().map(|err| err.to_string()))
                .collect(),
        );
        let until = epoch(e).await?.checked_add(1).context(InvalidSnafu {
            reason: "Invalid experiment timestamp",
        })?;
        self.export_until_epoch = Some(until);
        self.save(paths)?;
        if let Some(since) = self.export_since_epoch.filter(|t| *t > 0) {
            let journal = format!(
                "sudo -n journalctl -u natsume-bench.service -o json --no-pager --since=@{since} \
                    --until=@{until}"
            );
            collect(
                server,
                &journal,
                &paths.local.join("raw/natsume-bench.jsonl"),
            )
            .await?;
        }
        let work = &paths.loadgen;
        let run = &paths.server;
        for (host, source, dest) in [
            (
                server,
                format!("sudo -n cat {run}/resources.csv"),
                "resources.csv",
            ),
            (
                loadgen,
                format!("cat {work}/run/events.csv.gz"),
                "loadgen-events.csv.gz",
            ),
            (
                loadgen,
                format!("cat {work}/run/run.json"),
                "loadgen-run.json",
            ),
            (loadgen, format!("cat {work}/loadgen.log"), "loadgen.log"),
        ] {
            if let Err(error) = collect(host, &source, &paths.local.join(dest)).await {
                tracing::error!("Failed to collect {dest}: {error}");
                self.collection_error = true;
            }
        }
        if e.actions
            .iter()
            .any(|a| a.kind == Kind::Perf && a.call_graph != Some(Graph::Dwarf))
        {
            collect(
                server,
                &format!("sudo -n cat {run}/perf.data"),
                &paths.local.join("perf.data"),
            )
            .await?;
        }
        for (kind, name) in [(Kind::Export, "export"), (Kind::Probe, "probe")] {
            if e.actions.iter().any(|a| a.kind == kind) {
                collect(
                    loadgen,
                    &format!("cat {work}/{name}/events.csv.gz"),
                    &paths.local.join(format!("{name}-events.csv.gz")),
                )
                .await?;
            }
        }
        self.collect_restarts(paths).await?;
        self.save(paths)?;
        let status = if self.status == Status::Completed {
            "completed"
        } else {
            "failed"
        };
        fs::write(
            paths.local.join("summary.md"),
            format!(
                "# {}\n\nStatus: {status}. {} Raw data and window.json retained.\n",
                e.name,
                self.error.as_deref().unwrap_or_default()
            ),
        )?;
        Ok(())
    }
}

async fn epoch(e: &Experiment) -> Result<u64> {
    Ok(remote(&e.hosts.server, "date +%s").await?.parse()?)
}

async fn check_sampler(e: &Experiment) -> Result<()> {
    remote(
        &e.hosts.server,
        "systemctl is-active --quiet natsume-experiment-sampler",
    )
    .await?;
    Ok(())
}

async fn preflight(e: &Experiment, paths: &Paths) -> Result<()> {
    let server = &e.hosts.server;
    let loadgen = &e.hosts.loadgen;
    let version = &e.version;
    let script = format!(
        "sudo -n test ! -e {}\n\
            systemctl show natsume-bench -p ExecStart --value | grep -F \
            /opt/natsume-bench/{version}/",
        paths.server
    );
    remote(server, &script).await?;
    let fingerprint = remote(
        server,
        &format!(
            r#"test "$(systemctl is-enabled natsume-server)" = disabled
test "$(systemctl show natsume-server -p MainPID --value)" = 0
sha256sum /opt/natsume-bench/{version}/natsume-server
date -u +%FT%TZ"#
        ),
    )
    .await?;
    fs::write(
        paths.local.join("server-fingerprint.txt"),
        format!("{fingerprint}\n"),
    )?;
    let fingerprint = remote(loadgen, &format!("sha256sum {INPUT}/natsume-loadgen")).await?;
    fs::write(
        paths.local.join("loadgen-fingerprint.txt"),
        format!("{fingerprint}\n"),
    )?;
    let work = quote(&paths.loadgen);
    let source = quote(&format!("{INPUT}/{}", e.fleet_baseline));
    let fleet = quote(&format!("{}/fleet", paths.loadgen));
    let clear = if e.cold_etag {
        format!("find {fleet} -maxdepth 1 -name 'logos-*.json' -delete")
    } else {
        ":".to_owned()
    };
    remote(
        loadgen,
        &format!("test ! -e {work}\nmkdir -m 700 -p {work}\ncp -a {source} {fleet}\n{clear}"),
    )
    .await?;
    Ok(())
}

async fn restore(e: &Experiment, paths: &Paths) -> Result<()> {
    let server = &e.hosts.server;
    let restore = fs::read_to_string("bench/run/restore.sh")?;
    remote(
        server,
        &format!(
            "sudo -n bash -se -- {} {} <<'RESTORE'\n{restore}\nRESTORE",
            quote(&e.version),
            quote(&e.baseline)
        ),
    )
    .await?;
    let fingerprint = remote(
        server,
        r#"sudo -n sha256sum /proc/"$(systemctl show natsume-bench -p MainPID --value)"/exe
systemctl show natsume-bench -p ExecStart"#,
    )
    .await?;
    fs::write(
        paths.local.join("running-server-fingerprint.txt"),
        format!("{fingerprint}\n"),
    )?;
    let run = &paths.server;
    let sampler = fs::read_to_string("bench/run/sample.sh")?;
    let script = format!(
        "sudo -n install -d -m 700 {}\n\
        sudo -n tee {} >/dev/null <<'SAMPLER'\n{sampler}\nSAMPLER\n\
        sudo -n systemd-run --collect --unit=natsume-experiment-sampler -p StandardError=journal \
        -p StandardOutput=append:{run}/resources.csv /bin/bash {run}/sample.sh {} {}",
        quote(run),
        quote(&format!("{run}/sample.sh")),
        e.sample_seconds,
        e.hosts.port
    );
    remote(server, &script).await?;
    Ok(())
}

async fn execute(e: &Experiment, paths: &Paths) -> Result<()> {
    let mut state = State::new(e);
    let outcome = interruptible(state.measure(paths)).await;
    if let Err(error) = &outcome {
        state.status = Status::Failed;
        state.error = Some(format!("Error: {error}"));
        tracing::error!("{error}");
    }
    state.finish(paths).await?;
    outcome.context(RunFailedSnafu { name: &e.name })?;
    if state.status == Status::Completed
        && let Some(schedule) = &state.schedule
    {
        analyze::experiment(
            &paths.local,
            clock::micros(schedule.steady_start_epoch),
            clock::micros(schedule.steady_end_epoch),
        )?;
        summary(&paths.local)?;
    }
    ensure!(
        state.status == Status::Completed
            && state.cleanup_errors.is_some_and(|errors| errors.is_empty())
            && !state.collection_error,
        ValidationSnafu {
            message: format!("Experiment {} did not complete cleanly", e.name)
        }
    );
    tracing::info!(target: "bench_result", "{}: collected and analyzed in {RESULTS}/{}-{}", e.name, e.date, e.name);
    Ok(())
}

pub(in crate::bench) fn run(path: &str) -> Result<()> {
    let encoded = fs::read_to_string(path)?;
    let experiment = config::parse(&encoded)?;
    let paths = Paths::new(&experiment);
    paths.start(&experiment, &encoded)?;
    block_on(execute(&experiment, &paths))
}
