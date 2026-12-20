use std::{fs, path::Path, process::Stdio, time::Duration};

use regex::Regex;
use snafu::{OptionExt as _, ensure};
use tokio::{io::AsyncWriteExt as _, process::Command, runtime::Builder, time::sleep};

use super::{Experiment, INPUT, InvalidSnafu, Result, config, io, quote};
use crate::bench::CommandSnafu;

const OPTIONS: [&str; 10] = [
    "-o",
    "BatchMode=yes",
    "-o",
    "StrictHostKeyChecking=yes",
    "-o",
    "UpdateHostKeys=no",
    "-o",
    "ForwardAgent=no",
    "-o",
    "ConnectTimeout=10",
];

pub(super) fn block_on<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

/// Cancel the current SSH operation on a signal and let the caller clean up both hosts.
pub(super) async fn interruptible(work: impl Future<Output = Result<()>>) -> Result<()> {
    tokio::select! {
        biased;
        signal = interrupted() => {
            signal?;
            InvalidSnafu { reason: "Interrupted" }.fail()
        }
        result = work => result,
    }
}

#[cfg(unix)]
async fn interrupted() -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = interrupt.recv() => {},
        _ = terminate.recv() => {},
    }
    Ok(())
}

#[cfg(not(unix))]
async fn interrupted() -> Result<()> {
    tokio::signal::ctrl_c().await?;
    Ok(())
}

// Remote stderr and arguments may contain sensitive data. Only report the exit status.
fn process(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

pub(super) fn ssh(host: &str, script: &str) -> Command {
    let mut cmd = process("ssh");
    cmd.args(OPTIONS).args([host, script]);
    cmd
}

fn text(program: &'static str, output: &std::process::Output) -> Result<String> {
    ensure!(
        output.status.success(),
        CommandSnafu {
            program,
            status: output.status
        }
    );
    Ok(io::trim(&String::from_utf8_lossy(&output.stdout)).to_owned())
}

pub(super) async fn command(program: &'static str, args: &[&str]) -> Result<String> {
    let output = process(program).args(args).output().await?;
    text(program, &output)
}

pub(super) async fn remote(host: &str, script: &str) -> Result<String> {
    let mut child = ssh(host, "bash -se").stdin(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().context(InvalidSnafu {
        reason: "Missing SSH input",
    })?;
    let send = async move {
        input.write_all(b"set -euo pipefail\n").await?;
        input.write_all(script.as_bytes()).await
    };
    let ((), output) = tokio::try_join!(send, child.wait_with_output())?;
    text("ssh", &output)
}

pub(super) async fn collect(host: &str, script: &str, path: &Path) -> Result<()> {
    let file = fs::File::create_new(path)?;
    let status = ssh(host, script).stdout(file).status().await?;
    ensure!(
        status.success(),
        CommandSnafu {
            program: "Collection",
            status
        }
    );
    Ok(())
}

pub(in crate::bench) fn symbols(mode: &str, path: &str) -> Result<()> {
    let e = config::parse(&fs::read_to_string(path)?)?;
    let binary = if mode == "on-fp" {
        "natsume-server-frame-pointers"
    } else {
        "natsume-server-symbols"
    };
    let change = if mode == "off" {
        r#"if test -d "$directory"; then
  test "$(stat -c %u "$directory")" = 0
  mode=$(stat -c %a "$directory")
  test $((8#$mode & 0022)) -eq 0
  rm -f "$directory/profile.conf"
fi"#
        .to_owned()
    } else {
        let version = &e.version;
        format!(
            r#"test -x /opt/natsume-bench/{version}/{binary}
install -d -m 755 "$directory"
test ! -e "$directory/profile.conf"
cat > "$directory/profile.conf" <<'UNIT'
[Service]
ExecStart=
ExecStart=/opt/natsume-bench/{version}/{binary} serve
UNIT"#
        )
    };
    let script = format!(
        r#"test "$(systemctl show natsume-bench -p MainPID --value)" = 0
sudo -n bash -se <<'SYMBOLS'
set -euo pipefail
directory=/run/systemd/system/natsume-bench.service.d
{change}
systemctl daemon-reload
systemctl show natsume-bench -p ExecStart
SYMBOLS"#
    );
    block_on(remote(&e.hosts.server, &script))?;
    Ok(())
}

pub(in crate::bench) fn prepare(devices: &str, path: &str) -> Result<()> {
    let experiment = config::parse(&fs::read_to_string(path)?)?;
    let requested = io::numeric_text(devices);
    let devices = [500_u32, 600, 800, 1200]
        .into_iter()
        .find(|n| f64::from(*n).total_cmp(&requested).is_eq())
        .context(InvalidSnafu {
            reason: "Prepare supports the capacity ladder's 500/600/800/1200 baselines",
        })?;
    block_on(prepare_baseline(&experiment, devices))
}

async fn prepare_baseline(e: &Experiment, devices: u32) -> Result<()> {
    let server = &e.hosts.server;
    let loadgen = &e.hosts.loadgen;
    let base = format!("/srv/natsume-bench/{}", e.version);
    let snapshot = format!("baseline-{devices}.tar.gz");
    let restore = fs::read_to_string("bench/run/restore.sh")?;
    remote(
        server,
        &format!(
            "test ! -e {}\nsudo -n bash -se -- {} baseline.tar.gz <<'RESTORE'\n{restore}\nRESTORE",
            quote(&format!("{base}/{snapshot}")),
            quote(&e.version)
        ),
    )
    .await?;
    let result = interruptible(enroll(e, devices, &base, &snapshot)).await;
    let stop_loadgen = remote(
        loadgen,
        r#"if test "$(systemctl show natsume-prepare-loadgen -p LoadState --value)" = loaded; then sudo -n systemctl stop natsume-prepare-loadgen; fi"#,
    ).await;
    let stop_server = remote(server, "sudo -n systemctl stop natsume-bench").await;
    result?;
    stop_loadgen?;
    stop_server?;
    Ok(())
}

async fn enroll(e: &Experiment, devices: u32, base: &str, snapshot: &str) -> Result<()> {
    let loadgen = &e.hosts.loadgen;
    let work = format!("{INPUT}/prepare-{devices}");
    let quoted = quote(&work);
    let url = quote(&e.hosts.server_url);
    let script = format!(
        "test ! -e {quoted}\n\
            mkdir -m 700 {quoted}\n\
            cp -a {INPUT}/fleet-baseline {work}/fleet\n\
            {INPUT}/natsume-loadgen setup --server {url} --trust-root {INPUT}/control-ca.crt \
            --operator-login synthetic-admin --operator-password-file {INPUT}/operator-password \
            --output-dir {work}/fixture --logo-directory {INPUT}/logos --reuse-logos --teams \
            {devices} --schools 140 > {work}/setup.log 2>&1\n\
            sudo -n systemd-run --collect --unit=natsume-prepare-loadgen -p User=icpc -p \
            LimitNOFILE=65536 -p KillSignal=SIGINT -p TimeoutStopSec=30 -p \
            StandardOutput=append:{work}/enroll.log /usr/bin/numactl --cpunodebind=0 --membind=0 \
            {INPUT}/natsume-loadgen run --server {url} --trust-root {INPUT}/control-ca.crt \
            --state-dir {work}/fleet --seat-plan {work}/fixture/seats.csv --output-dir \
            {work}/enrollment --seed 418 --devices {devices} --ramp 5s --duration 5m \
            --logo-interval 0s"
    );
    remote(loadgen, &script).await?;
    let expected = format!("connected={devices} devices={devices}");
    let mut ready = false;
    for _ in 0..36 {
        sleep(Duration::from_secs(5)).await;
        let log = remote(loadgen, &format!("tail -n 1 {work}/enroll.log")).await?;
        if log.contains(&expected) {
            ready = true;
            break;
        }
    }
    ensure!(
        ready,
        InvalidSnafu {
            reason: "Baseline enrollment did not finish"
        }
    );
    let update = format!(
        r#"sudo -n systemctl stop natsume-prepare-loadgen
for ((i=418;i<{devices};i++)); do printf -v target '%05d' "$i"; printf -v source '%05d' "$((i % 140))"; cp {INPUT}/fleet-baseline/logos-$source.json {work}/fleet/logos-$target.json; done
chmod 600 {work}/fleet/logos-*.json"#
    );
    remote(loadgen, &update).await?;
    let script = format!(
        "sudo -n systemctl stop natsume-bench\n\
            sudo -n bash -se <<'SNAPSHOT'\n\
            set -euo pipefail\n\
            umask 077\n\
            cd {base}\n\
            test ! -e {snapshot}\n\
            tar --xattrs --acls --numeric-owner -cpzf {snapshot} data\n\
            sha256sum {snapshot} > {snapshot}.sha256\n\
            sha256sum -c {snapshot}.sha256\n\
            tar -tzf {snapshot} >/dev/null\n\
            SNAPSHOT"
    );
    remote(&e.hosts.server, &script).await?;
    tracing::info!(target: "bench_result", "Prepared N={devices}; enrolled fleet remains on B; snapshot remains on A");
    Ok(())
}

pub(in crate::bench) fn bootstrap(path: &str) -> Result<()> {
    let e = config::parse(&fs::read_to_string(path)?)?;
    ensure!(
        Regex::new(r"^v[0-9]+\.[0-9]+\.[0-9]+$")?.is_match(&e.version),
        InvalidSnafu {
            reason: "Invalid version"
        }
    );
    block_on(bootstrap_operator(&e))
}

async fn bootstrap_operator(e: &Experiment) -> Result<()> {
    let server = &e.hosts.server;
    let directory = remote(
        server,
        "sudo -n mktemp -d /run/natsume-bench-bootstrap.XXXXXXXX",
    )
    .await?;
    // Only remove the directory created by the root-only mktemp command.
    ensure!(
        Regex::new(r"^/run/natsume-bench-bootstrap\.[A-Za-z0-9]{8}$")?.is_match(&directory),
        InvalidSnafu {
            reason: "Invalid bootstrap directory"
        }
    );
    let result = interruptible(relay_envelope(e, &directory)).await;
    let cleanup = ssh(server, &format!("sudo -n rm -rf -- {}", quote(&directory)))
        .output()
        .await;
    let public = remote(
        &e.hosts.loadgen,
        &format!("rm -f {INPUT}/bootstrap-public.pem"),
    )
    .await;
    text("ssh", &cleanup?)?;
    public?;
    result
}

async fn relay_envelope(e: &Experiment, directory: &str) -> Result<()> {
    let server = &e.hosts.server;
    let loadgen = &e.hosts.loadgen;
    let key = quote(&format!("{directory}/key.pem"));
    let helper = quote(&format!("{directory}/bootstrap.exp"));
    let expect = fs::read_to_string("bench/run/bootstrap.exp")?;
    let script = format!(
        "command -v expect >/dev/null\n\
            test \"$(systemctl show natsume-bench -p MainPID --value)\" = 0\n\
            sudo -n openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out {key} \
            2>/dev/null\n\
            sudo -n tee {helper} >/dev/null <<'EXPECT'\n\
            {expect}\n\
            EXPECT"
    );
    remote(server, &script).await?;
    let public = remote(server, &format!("sudo -n openssl pkey -in {key} -pubout")).await?;
    ensure!(
        !public.lines().any(|line| line == "PUBLIC"),
        InvalidSnafu {
            reason: "Invalid bootstrap public key"
        }
    );
    remote(
        loadgen,
        &format!("umask 077\ncat > {INPUT}/bootstrap-public.pem <<'PUBLIC'\n{public}\nPUBLIC"),
    )
    .await?;

    let encrypt = format!(
        "openssl pkeyutl -encrypt -pubin -inkey {INPUT}/bootstrap-public.pem -pkeyopt \
            rsa_padding_mode:oaep -in {INPUT}/operator-password"
    );
    let mut source = ssh(loadgen, &encrypt).spawn()?;
    let envelope = source.stdout.take().context(InvalidSnafu {
        reason: "Missing bootstrap pipe",
    })?;
    let pipe: Stdio = envelope.try_into()?;
    let mut relay = ssh(
        server,
        &format!(
            "sudo -n expect {helper} {} {}",
            quote(directory),
            quote(&e.version)
        ),
    )
    .stdin(pipe)
    .stdout(Stdio::null())
    .spawn()?;
    let (sender, receiver) = tokio::try_join!(source.wait(), relay.wait())?;
    ensure!(
        sender.success() && receiver.success(),
        InvalidSnafu {
            reason: "Bootstrap failed; terminal transcript withheld"
        }
    );
    tracing::info!(target: "bench_result", "Synthetic operator bootstrap completed through a remote PTY");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_options_and_remote_command() {
        let command = ssh("test@server", "bash -se");
        assert_eq!(command.as_std().get_program(), "ssh");
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "UpdateHostKeys=no",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ConnectTimeout=10",
                "test@server",
                "bash -se"
            ]
        );
    }
}
