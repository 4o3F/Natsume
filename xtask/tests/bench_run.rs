//! Exercise the remote CLI with isolated, local SSH responses.
#![cfg(target_os = "linux")]

use std::{
    fs, io,
    os::unix::fs::PermissionsExt as _,
    path::Path,
    process::{Command, Output},
};

use serde_json::Value;
use snafu::Snafu;
use tempfile::{TempDir, tempdir};

#[derive(Debug, Snafu)]
enum TestError {
    #[snafu(context(false))]
    Fixture { source: io::Error },
    #[snafu(context(false))]
    Json { source: serde_json::Error },
}

const BASE: &str = "context/bench/data/results/2026-11-03-local";

fn fixture() -> Result<TempDir, TestError> {
    let dir = tempdir()?;
    let root = dir.path();
    fs::create_dir_all(root.join("context/bench/data/results"))?;
    fs::create_dir_all(root.join("bench/run"))?;
    for file in ["sample.sh", "restore.sh", "bootstrap.exp"] {
        let path = Path::new("bench/run").join(file);
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(&path),
            root.join(&path),
        )?;
    }
    fs::write(root.join("ssh"), include_str!("fixtures/bench_ssh.sh"))?;
    fs::set_permissions(root.join("ssh"), fs::Permissions::from_mode(0o700))?;
    fs::write(
        root.join("experiment.toml"),
        r#"
name = "local"
devices = 2
warmup_seconds = 0
ramp_seconds = 0
steady_seconds = 2
sample_seconds = 1
[hosts]
server = "runner@server.invalid"
loadgen = "runner@load.invalid"
server_url = "https://server.invalid:9443"
"#,
    )?;
    Ok(dir)
}

fn invoke(dir: &TempDir, args: &[&str], env: &[(&str, &str)]) -> Result<Output, TestError> {
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(dir.path())
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env_remove("RELAY_STATUS")
        .env_remove("INTERRUPT")
        .env_remove("BOOTSTRAP_DIRECTORY")
        .env_remove("BOOTSTRAP_PUBLIC")
        .envs(env.iter().copied())
        .arg("bench")
        .args(args)
        .arg("experiment.toml")
        .output()?;
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("withheld-transcript") && !text.contains("fixture-envelope"));
    }
    Ok(output)
}

fn calls(dir: &TempDir) -> Result<String, TestError> {
    Ok(fs::read_to_string(dir.path().join("calls"))?)
}

fn window(dir: &TempDir) -> Result<Value, TestError> {
    Ok(serde_json::from_slice(&fs::read(
        dir.path().join(BASE).join("window.json"),
    )?)?)
}

#[test]
fn collect_analyze_and_refuse_existing_directory() -> Result<(), TestError> {
    let dir = fixture()?;
    let output = invoke(&dir, &["run"], &[])?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let base = dir.path().join(BASE);
    let state = window(&dir)?;
    assert_eq!(state["status"], "completed");
    assert_eq!(state["steady_start_epoch"], 1_893_546_000);
    assert_eq!(state["steady_end_epoch"], 1_893_546_002);
    for file in [
        "analysis/summary.json",
        "analysis/requests.csv.gz",
        "analysis-completeness.json",
        "active.csv",
        "metrics.json",
        "summary.md",
    ] {
        assert!(base.join(file).is_file(), "missing {file}");
    }
    let trace = calls(&dir)?;
    assert_eq!(trace.matches(" clock\n").count(), 4);
    for step in [
        "restore",
        "sampler",
        "launch",
        "stop-loadgen",
        "stop-server",
    ] {
        assert!(trace.lines().any(|line| line == step), "missing {step}");
    }
    assert!(!invoke(&dir, &["run"], &[])?.status.success());
    assert_eq!(calls(&dir)?, trace);
    assert_eq!(window(&dir)?, state);
    Ok(())
}

#[test]
fn interruption_stops_both_hosts_and_retains_results() -> Result<(), TestError> {
    for signal in ["INT", "TERM"] {
        let dir = fixture()?;
        let output = invoke(&dir, &["run"], &[("INTERRUPT", signal)])?;
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            output.stderr,
            b"Interrupted\nExperiment local did not complete cleanly\n"
        );
        let trace = calls(&dir)?;
        assert!(trace.contains("stop-server") && trace.contains("stop-loadgen"));
        let state = window(&dir)?;
        assert_eq!(state["status"], "failed");
        assert_eq!(state["error"], "Error: Interrupted");
        assert!(
            dir.path()
                .join(BASE)
                .join("raw/natsume-bench.jsonl")
                .is_file()
        );
    }
    Ok(())
}

#[test]
fn bootstrap_cleans_both_hosts_on_success_and_failure() -> Result<(), TestError> {
    for status in ["0", "7"] {
        let dir = fixture()?;
        let output = invoke(&dir, &["bootstrap"], &[("RELAY_STATUS", status)])?;
        assert_eq!(output.status.success(), status == "0");
        assert_eq!(
            calls(&dir)?,
            "helper\npublic\nrelay\nclear-private\nclear-public\n"
        );
    }
    Ok(())
}

#[test]
fn bootstrap_rejects_untrusted_paths_and_heredoc_delimiters() -> Result<(), TestError> {
    let dir = fixture()?;
    let output = invoke(
        &dir,
        &["bootstrap"],
        &[(
            "BOOTSTRAP_DIRECTORY",
            "/run/natsume-bench-bootstrap.01234567/..",
        )],
    )?;
    assert!(!output.status.success());
    assert_eq!(output.stderr, b"Invalid bootstrap directory\n");
    assert!(!dir.path().join("calls").exists());

    let output = invoke(
        &dir,
        &["bootstrap"],
        &[(
            "BOOTSTRAP_PUBLIC",
            "fixture-public-key\nPUBLIC\nwithheld-transcript",
        )],
    )?;
    assert!(!output.status.success());
    assert_eq!(output.stderr, b"Invalid bootstrap public key\n");
    assert_eq!(calls(&dir)?, "helper\nclear-private\nclear-public\n");
    Ok(())
}

#[test]
fn malformed_config_does_not_echo_source_lines() -> Result<(), TestError> {
    let dir = fixture()?;
    fs::write(
        dir.path().join("experiment.toml"),
        "name = 'withheld-transcript",
    )?;
    let output = invoke(&dir, &["run"], &[])?;
    assert!(!output.status.success());
    assert_eq!(output.stderr, b"Invalid experiment TOML\n");
    assert!(!dir.path().join("calls").exists());
    Ok(())
}

#[test]
fn failed_enrollment_stops_loadgen_and_bench() -> Result<(), TestError> {
    let dir = fixture()?;
    assert!(!invoke(&dir, &["prepare", "418"], &[])?.status.success());
    assert!(!dir.path().join("calls").exists());
    assert!(!invoke(&dir, &["prepare", "500"], &[])?.status.success());
    assert_eq!(
        calls(&dir)?,
        "restore\nenrollment\nstop-enrollment\nstop-bench\n"
    );
    Ok(())
}

#[test]
fn symbols_selects_frame_pointers() -> Result<(), TestError> {
    let dir = fixture()?;
    assert!(invoke(&dir, &["symbols", "on-fp"], &[])?.status.success());
    assert_eq!(calls(&dir)?, "frame-pointers\n");
    Ok(())
}
