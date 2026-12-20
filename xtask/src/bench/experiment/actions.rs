use std::fmt::Write as _;

use serde::Serialize;
use snafu::OptionExt as _;

use super::{
    Action, Experiment, Graph, INPUT, InvalidSnafu, Kind, Result,
    clock::{self, LocalClock, Schedule},
    quote,
    remote::remote,
    runner::Paths,
    scenario,
};

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Record<'a> {
    Triggered {
        #[serde(flatten)]
        action: &'a Action,
        before_ts_us: u64,
        after_ts_us: u64,
    },
    Restart {
        kind: Kind,
        planned_ts_us: u64,
        before_ts_us: u64,
        after_ts_us: u64,
    },
}

fn restart_script(actions: &[Action], start: f64) -> String {
    let mut script = String::from(
        "#!/bin/bash\nset -euo pipefail\nprintf \"kind,planned_ts_us,before_ts_us,after_ts_us\\n\"\n",
    );
    let mut restarts: Vec<_> = actions.iter().filter(|a| a.kind == Kind::Restart).collect();
    restarts.sort_by_key(|a| a.at);
    for action in restarts {
        let target = (start + clock::micros(action.at)).round();
        let _ = writeln!(
            script,
            r#"pause=$(awk -v target={target} -v now="$(date +%s%6N)" 'BEGIN {{remaining=(target-now)/1000000; printf "%.6f", (remaining>0?remaining:0)}}')
sleep "$pause"
before=$(date +%s%6N)
systemctl restart natsume-bench >&2
after=$(date +%s%6N)
printf 'restart,%s,%s,%s\n' {target} "$before" "$after""#
        );
    }
    script
}

pub(super) async fn launch(e: &Experiment, paths: &Paths, schedule: &Schedule) -> Result<()> {
    let work = &paths.loadgen;
    let run = &paths.server;
    let scenario = scenario(e, e.warmup_seconds + e.steady_seconds + 30, None)?;
    let scenario_file = quote(&format!("{work}/scenario.toml"));
    let launch_file = quote(&format!("{work}/launch.sh"));
    let url = quote(&e.hosts.server_url);
    let seats = &e.seats;
    let start = schedule.load_start_b;
    let script = format!(
        "cat > {scenario_file} <<'SCENARIO'\n\
            {scenario}SCENARIO\n\
            cat > {launch_file} <<'LAUNCH'\n\
            #!/bin/bash\n\
            set -euo pipefail\n\
            exec /usr/bin/numactl --cpunodebind=0 --membind=0 {INPUT}/natsume-loadgen run --server \
            {url} --trust-root {INPUT}/control-ca.crt --state-dir {work}/fleet --seat-plan \
            {INPUT}/{seats} --output-dir {work}/run --seed 418 --start-at-unix-us {start} --arrival \
            uniform --scenario {work}/scenario.toml --operator-login synthetic-admin \
            --operator-password-file {INPUT}/operator-password\n\
            LAUNCH\n\
            sudo -n systemd-run --collect --unit=natsume-experiment-loadgen -p User=icpc -p \
            LimitNOFILE=65536 -p KillSignal=SIGINT -p TimeoutStopSec=30 -p \
            StandardOutput=append:{work}/loadgen.log -p StandardError=inherit /bin/bash \
            {work}/launch.sh"
    );
    remote(&e.hosts.loadgen, &script).await?;
    if e.actions.iter().any(|a| a.kind == Kind::Restart) {
        let script = restart_script(&e.actions, clock::micros(schedule.steady_start_epoch));
        let script = format!(
            "sudo -n tee {run}/actions.sh >/dev/null <<'ACTIONS'\n\
                {script}\n\
                ACTIONS\n\
                sudo -n systemd-run --collect --unit=natsume-experiment-actions -p \
                StandardError=journal -p StandardOutput=append:{run}/actions.csv /bin/bash \
                {run}/actions.sh"
        );
        remote(&e.hosts.server, &script).await?;
    }
    Ok(())
}

pub(super) fn due(action: &Action, schedule: &Schedule) -> u64 {
    let target = schedule.steady_start_epoch + action.at;
    if action.kind == Kind::Export {
        target - 10
    } else {
        target
    }
}

pub(super) async fn trigger<'a>(
    action: &'a Action,
    e: &Experiment,
    paths: &Paths,
    schedule: &Schedule,
    clock: &LocalClock,
) -> Result<Record<'a>> {
    let server = &e.hosts.server;
    let loadgen = &e.hosts.loadgen;
    let url = quote(&e.hosts.server_url);
    let work = &paths.loadgen;
    let before_ts_us = remote(server, "date +%s%6N").await?.parse()?;
    match action.kind {
        Kind::Export => {
            let at = schedule.export_time(action.at, clock.both(e).await?);
            let script = format!(
                "sudo -n systemd-run --collect --unit=natsume-experiment-export -p User=icpc -p \
                    StandardOutput=append:{work}/export.log /usr/bin/numactl --cpunodebind=0 --membind=0 \
                    {INPUT}/natsume-loadgen export --server {url} --trust-root {INPUT}/control-ca.crt \
                    --operator-login synthetic-admin --operator-password-file {INPUT}/operator-password \
                    --output-dir {work}/export --at-unix-us {at}"
            );
            remote(loadgen, &script).await?;
        }
        Kind::Perf => {
            let graph = if action.call_graph == Some(Graph::Dwarf) {
                "dwarf,16384"
            } else {
                "fp"
            };
            let seconds = action.seconds.context(InvalidSnafu {
                reason: "Invalid perf duration",
            })?;
            let script = format!(
                "sudo -n systemd-run --collect --unit=natsume-experiment-perf /usr/bin/perf record -F 99 \
                    --call-graph {graph} -p \"$(systemctl show natsume-bench -p MainPID --value)\" -o \
                    {}/perf.data -- sleep {seconds}",
                paths.server
            );
            remote(server, &script).await?;
        }
        Kind::Probe => {
            let script = format!(
                "sudo -n systemd-run --collect --unit=natsume-experiment-probe -p User=icpc -p \
                    StandardOutput=append:{work}/probe.log /usr/bin/numactl --cpunodebind=0 --membind=0 \
                    {INPUT}/natsume-loadgen probe --server {url} --trust-root {INPUT}/control-ca.crt \
                    --operator-login synthetic-admin --operator-password-file {INPUT}/operator-password \
                    --output-dir {work}/probe"
            );
            remote(loadgen, &script).await?;
        }
        Kind::Restart => {
            return InvalidSnafu {
                reason: "Restart must be scheduled on the server",
            }
            .fail();
        }
    }
    let after_ts_us = remote(server, "date +%s%6N").await?.parse()?;
    Ok(Record::Triggered {
        action,
        before_ts_us,
        after_ts_us,
    })
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::{
        fs, os::unix::fs::PermissionsExt as _, path::Path, process::Command, time::Duration,
    };

    use super::*;
    use crate::bench::io;

    fn fixture(dir: &Path, name: &str, body: &str) -> Result<()> {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/bash\n{body}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    fn bash(dir: &Path) -> Command {
        let mut command = Command::new("bash");
        command.env("PATH", format!("{}:/usr/bin:/bin", dir.display()));
        command.current_dir(dir);
        command
    }

    #[test]
    fn stopped_unit_keeps_sampling() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fixture(
            dir.path(),
            "systemctl",
            r#"case "$*" in *MainPID*) echo 0;; *ControlGroup*) echo /;; esac"#,
        )?;
        fixture(
            dir.path(),
            "ss",
            r#"test "${@: -1}" = :9443 || exit 1; printf "one\ntwo\n""#,
        )?;
        let mut child = bash(dir.path())
            .args([
                concat!(env!("CARGO_MANIFEST_DIR"), "/../bench/run/sample.sh"),
                "0.05",
                "9443",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        std::thread::sleep(Duration::from_millis(400));
        if child.try_wait()?.is_none() {
            Command::new("kill")
                .arg("-TERM")
                .arg(child.id().to_string())
                .output()?;
        }
        let output = child.wait_with_output()?;
        assert_eq!(output.stderr, b"");
        let path = dir.path().join("resources.csv");
        fs::write(&path, output.stdout)?;
        let mut stamps = Vec::new();
        io::rows(&path, |row| {
            assert_eq!(row.get("tcp_8443_established")?, "2");
            assert_eq!(row.get("cpu_user_percent")?, "");
            assert!(row.get("ts_us")?.parse::<u64>()? > 0);
            stamps.push(row.get("monotonic_s")?.parse::<f64>()?);
            Ok(())
        })?;
        assert!(stamps.len() >= 4);
        assert!((0.1..=1.0).contains(&(stamps[stamps.len() - 1] - stamps[0])));
        Ok(())
    }

    #[test]
    fn restart_records_actual_time_after_deadline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fixture(dir.path(), "systemctl", "exit 0")?;
        let start = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs_f64()
            + 0.2)
            * super::super::SECOND;
        let script = restart_script(
            &[Action {
                at: 0,
                kind: Kind::Restart,
                seconds: None,
                call_graph: None,
            }],
            start,
        );
        let output = bash(dir.path()).args(["-c", &script]).output()?;
        assert!(output.status.success());
        let row = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<_> = row.lines().nth(1).unwrap_or_default().split(',').collect();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0], "restart");
        let planned = fields[1].parse::<u64>()?;
        let before = fields[2].parse::<u64>()?;
        let after = fields[3].parse::<u64>()?;
        assert!(before >= planned - 1000 && after >= before && before <= planned + 2_000_000);
        Ok(())
    }
}
