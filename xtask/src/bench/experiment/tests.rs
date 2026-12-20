use std::fs;

use super::*;

pub(super) const HOSTS: &str = r#"
[hosts]
server = "runner@server.example"
loadgen = "runner@load.example"
server_url = "https://server.example:9443""#;

fn check_invalid(text: &str, expected: &str) {
    let Err(error) = config::parse(text) else {
        panic!("accepted invalid experiment, expected {expected}")
    };
    assert_eq!(error.to_string(), expected);
}

#[test]
fn invalid_paths_unknown_fields_timing_and_rates() {
    for (input, reason) in [
        ("devicez=1", "Unknown experiment key devicez"),
        ("'测试'=1", "Unknown experiment key 测试"),
        ("actions={}", "value.actions is not iterable"),
        ("actions='not a list'", "Invalid action"),
        ("panel_rates=[1]", "Invalid panel rate"),
        ("baseline='../secret.tar.gz'", "Invalid baseline"),
        ("seats='/seats.csv'", "Invalid seats"),
        ("fleet_baseline='a b'", "Invalid fleet_baseline"),
        ("steady_seconds=0", "Invalid experiment size"),
        ("devices=100001", "Invalid experiment size"),
        ("sample_seconds=0", "Invalid experiment size"),
        ("tabs=1001", "Invalid experiment size"),
        ("ramp_seconds=-1", "Invalid ramp_seconds"),
        ("warmup_seconds=0.5", "Invalid warmup_seconds"),
        (
            "logo_interval_seconds=9007199254740992",
            "Invalid logo_interval_seconds",
        ),
        ("require_active=0", "Invalid boolean"),
        ("cold_etag='true'", "Invalid boolean"),
        ("date='2026-1-01'", "Invalid date"),
        ("scenario='bad name'", "Invalid scenario"),
        ("[panel_rates]\n'/wrong'=1", "Invalid panel rate"),
        ("[panel_rates]\n'/devices'=nan", "Invalid panel rate"),
        ("[panel_rates]\n'/devices'=0.00001", "Invalid panel rate"),
        ("[panel_rates]\n'/devices'=60001", "Invalid panel rate"),
        ("[[actions]]\nat=600\nkind='restart'", "Invalid action"),
        ("[[actions]]\nat=0\nkind='other'", "Invalid action"),
        (
            "[[actions]]\nat=0\nkind='perf'\ncall_graph='bad'",
            "Invalid perf call graph",
        ),
        (
            "[[actions]]\nat=599\nkind='perf'\nseconds=2",
            "Invalid perf duration",
        ),
        ("[[actions]]\nat=1\nkind='perf'", "Invalid perf duration"),
    ] {
        check_invalid(&format!("name='x'\n{input}{HOSTS}"), reason);
    }
}

#[test]
fn hosts_and_origins() -> Result<()> {
    check_invalid("name='hosts'", "Invalid hosts table");
    check_invalid(
        &format!("name='hosts'{HOSTS}\nport=8443"),
        "Invalid hosts table",
    );
    for (a, b, reason) in [
        (
            "runner@server.example",
            "-oProxyCommand=bad",
            "Invalid hosts.server: expected user@hostname",
        ),
        (
            "runner@server.example",
            "runner@server.example;touch bad",
            "Invalid hosts.server: expected user@hostname",
        ),
        (
            "runner@load.example",
            "runner@-bad",
            "Invalid hosts.loadgen: expected user@hostname",
        ),
        (
            "runner@load.example",
            "runner@server.example",
            "Server and loadgen must differ",
        ),
        (
            "https://server.example:9443",
            "bad",
            "Invalid hosts.server_url",
        ),
    ] {
        check_invalid(&format!("name='hosts'{}", HOSTS.replace(a, b)), reason);
    }
    for url in [
        "http://server.example:9443",
        "https://user:secret@server.example:9443",
        "https://server.example:9443/path",
        "https://server.example/",
        "https://server.example?x",
        "https://server.example#",
        "https://server.example:443",
        "https://SERVER.example",
    ] {
        check_invalid(
            &format!(
                "name='hosts'{}",
                HOSTS.replace("https://server.example:9443", url)
            ),
            "Invalid hosts.server_url: expected an HTTPS origin without credentials or path",
        );
    }
    let experiment = config::parse(&format!("name='hosts'{HOSTS}"))?;
    assert_eq!(experiment.hosts.server_url, "https://server.example:9443");
    Ok(())
}

#[test]
fn supplied_experiments_have_explicit_hosts() -> Result<()> {
    for entry in fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../bench/run/experiments"
    ))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "toml") {
            config::parse(&fs::read_to_string(path)?)?;
        }
    }
    Ok(())
}

#[test]
fn release_and_variant_labels() -> Result<()> {
    for version in ["v2.10.3", "v2-60fbe1a", "pr17-956b1b8", "A", "1.2-rc"] {
        let e = config::parse(&format!("name='label'\nversion='{version}'{HOSTS}"))?;
        assert_eq!(e.version, version);
    }
    for version in [
        "",
        ".hidden",
        "-option",
        "../escape",
        "a/b",
        "a_b",
        "a b",
        "a;id",
        "a\nb",
    ] {
        assert!(config::parse(&format!("name='label'\nversion='{version}'{HOSTS}")).is_err());
    }
    Ok(())
}

#[test]
fn calibration_and_export_schedule() -> Result<()> {
    let e = config::parse(&format!(
        "name='synthetic'\n[panel_rates]\n'/devices'=10.616666666666667\n'/session'=2.088888888888889{HOSTS}"
    ))?;
    let encoded = scenario(&e, 750, Some(127))?;
    assert!(encoded.contains("at = \"127s\""));
    assert!(
        encoded.contains("\"/devices\" = 10.616666666666667\n\"/session\" = 2.088888888888889")
    );
    assert_eq!(quote("a'b"), "'a'\"'\"'b'");
    Ok(())
}

#[test]
fn nearest_rank() {
    assert_eq!(stats(vec![]).p50, None);
    let distribution = stats(vec![100., 1., 2., 3.]);
    assert_eq!((distribution.p50, distribution.p99), (Some(2.), Some(100.)));
}

#[test]
fn event_alignment() -> Result<()> {
    let drift: Alignment = serde_json::from_str(
        r#"{"clock_start":{"A":{"offset_us":0,"local_ts_us":0},"B":{"offset_us":100}},"clock_end":{"A":{"offset_us":0,"local_ts_us":1000000},"B":{"offset_us":200}}}"#,
    )?;
    let constant: Alignment = serde_json::from_str(r#"{"clock_B_minus_A_us":20}"#)?;
    assert!((drift.server_timestamp(500_150.) - 500_000.).abs() < 1e-8);
    assert!((constant.server_timestamp(120.) - 100.).abs() < 1e-8);
    Ok(())
}

pub(super) fn gzip(path: &Path, text: &str) -> Result<()> {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write as _;
    let mut output = GzEncoder::new(fs::File::create(path)?, Compression::default());
    output.write_all(text.as_bytes())?;
    output.finish()?;
    Ok(())
}

// Digests from the TypeScript entry points cover the complete files, including whitespace.
pub(super) fn assert_digest(bytes: &[u8], expected: &str) {
    use sha2::{Digest as _, Sha256};
    assert_eq!(hex::encode(Sha256::digest(bytes)), expected);
}

fn dataset() -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("analysis"))?;
    fs::create_dir(root.join("raw"))?;
    fs::write(
        root.join("window.json"),
        r#"{
        "experiment":{"name":"synthetic","version":"v2.10.3","scenario":"test","devices":2,"steady_seconds":120,"sample_seconds":60},
        "clock_B_minus_A_us":5,"status":"completed","steady_start_epoch":1,"steady_end_epoch":121,
        "steady_start":"start","steady_end":"end","actions":[]
    }"#,
    )?;
    fs::write(
        root.join("resources.csv"),
        "ts_us,pid,user_ticks,sys_ticks,ticks_per_second,cpu_user_percent,cpu_sys_percent,rss_bytes,cgroup_memory_current_bytes,cgroup_memory_peak_bytes,threads,open_fds,tcp_8443_established\n\
        0,2,0,0,100,,,0,0,0,0,0,0\n\
        1000000,2,1,2,100,1,2,131072,2,3,4,5,6\n\
        61000000,2,5,6,100,2,5,262144,5,6,7,8,9\n\
        121000000,3,1,3,100,2,5,12,5,6,7,8,9\n",
    )?;
    fs::write(root.join("loadgen-run.json"), r#"{"dropped_events":0}"#)?;
    gzip(
        &root.join("loadgen-events.csv.gz"),
        "ts_us,event_kind,detail_code,device,latency_us\n\
        700005,handshake,RESUME,a,0\n\
        1000005,logo,304,a,1250\n\
        1000105,logo,200,a,1000\n\
        1000105,tcp_tls,TCP_REFUSED,b,0\n\
        1000305,disconnect,HTTPS,a,0\n\
        1000405,handshake,ENROLLMENT,a,0\n\
        2000005,operator_devices,200,a,1000\n",
    )?;
    gzip(
        &root.join("export-events.csv.gz"),
        "ts_us,event_kind,detail_code,device,latency_us\n2100005,operator_export,200,c,3000\n",
    )?;
    fs::write(
        root.join("analysis/summary.json"),
        r#"{"named_windows":{"steady":{"start":"start","end":"end"}},"processes":[{"start_ts_us":0}]}"#,
    )?;
    gzip(
        &root.join("analysis/requests.csv.gz"),
        "ts_us,event,route,status,duration_us\n\
        1000100,completed,/api/v2/device/control,101,1\n\
        1000200,completed,/api/v2/organizations/{organization_id}/logo,304,500\n\
        2000000,completed,/api/v2/exports/domjudge,200,100\n",
    )?;
    let completed = serde_json::json!({"MESSAGE":"HTTP request completed"});
    let bytes = serde_json::json!({"MESSAGE":b"HTTP request completed"});
    fs::write(
        root.join("raw/natsume-bench.jsonl"),
        format!("{completed}\n{bytes}\n{completed}\n"),
    )?;
    Ok(dir)
}

#[test]
fn summary_matches_reference_files() -> Result<()> {
    let dir = dataset()?;
    let root = dir.path();
    summary(root)?;
    assert_eq!(
        fs::read_to_string(root.join("active.csv"))?,
        "ts_us,active\n700000,1\n1000300,0\n1000400,1\n"
    );
    let metrics: serde_json::Value = read(root.join("metrics.json"))?;
    assert_eq!(metrics["cpu_sampled_seconds"], 60);
    assert_eq!(metrics["connection_failures"], 1);
    assert_eq!(metrics["max_logo_in_flight"], 2);
    assert_eq!(metrics["reconnect_successes"], 1);
    assert_digest(
        &fs::read(root.join("metrics.json"))?,
        "6f46376dd677e9f4588e0b6e697c698483d34d860dfb6fa8bcb32b9a5e6d0ae9",
    );
    assert_digest(
        &fs::read(root.join("analysis-completeness.json"))?,
        "c16bfe3b35f3ac015e5a868222fa524282ce2a3fef83ed246ea3c4834a3ed921",
    );
    assert_digest(
        &fs::read(root.join("summary.md"))?,
        "155e166396504a6aed394b0174590cdb4a9bf50d94fb32b9077520301b615d5a",
    );
    Ok(())
}

#[test]
fn summary_checks_extraction_and_coverage() -> Result<()> {
    let dir = dataset()?;
    let root = dir.path();
    fs::write(root.join("raw/natsume-bench.jsonl"), "")?;
    assert!(matches!(
        summary(root),
        Err(DataError::Invalid {
            reason: "Journal extraction count mismatch"
        })
    ));
    fs::write(root.join("resources.csv"), "ts_us\n")?;
    assert!(matches!(
        summary(root),
        Err(DataError::Invalid {
            reason: "Resource sample coverage below 90%"
        })
    ));
    Ok(())
}

#[test]
fn compare_matches_reference_and_replaces_previous_section() -> Result<()> {
    let dir = dataset()?;
    let root = dir.path();
    summary(root)?;
    let field = root.join("reference.json");
    fs::write(
        &field,
        r#"{"reconnect_storms":[{"process":"p04","delay_us":{},"peak_per_second":2},{"process":"p05","delay_us":{"count":1,"p50":125,"max":125},"peak_per_second":1}]}"#,
    )?;
    for _ in 0..2 {
        compare(root, field.to_str())?;
        let burst: serde_json::Value = read(root.join("burst.json"))?;
        assert_eq!(burst["field"][0]["process"], "p05");
        assert_eq!(burst["export_duration_us"]["p50"], 3000);
        assert_eq!(burst["curve"][0]["count"], 1);
        assert_digest(
            &fs::read(root.join("burst.json"))?,
            "812adb7ff0e07796704c1954527c9e8d7d98af5481c0e9693b278f1bf91c6176",
        );
        assert_digest(
            &fs::read(root.join("reconnect-120s.csv"))?,
            "f103dec99e7f57753de4f9de08a057c3edad40633b5b01f45b6f9dc7eb82f776",
        );
        assert_digest(
            &fs::read(root.join("summary.md"))?,
            "7ac779ce31bdcbeec5cddba4c3f82e78952db6f6158c5a7c52bad896693312af",
        );
    }
    Ok(())
}

#[test]
fn decimal_ties_and_nearby_values() {
    assert_eq!(fixed(0.125, 2), "0.13");
    assert_eq!(fixed(-0.0625, 3), "-0.063");
    assert_eq!(fixed(1.005, 2), "1.00");
    assert_eq!(fixed(-0.0, 3), "0.000");
}

#[test]
fn empty_enumerations_and_integral_floats() -> Result<()> {
    for rates in ["[]", "''", "false", "0"] {
        let e = config::parse(&format!(
            "name='x'\ndevices=418.0\nactions=''\npanel_rates={rates}{HOSTS}"
        ))?;
        assert_eq!(e.devices, 418);
        assert_eq!(e.panel_rates.0.len(), 0);
        assert_eq!(e.actions.len(), 0);
    }
    Ok(())
}

#[test]
fn compare_uses_first_process_after_restart_and_second_handshake() -> Result<()> {
    use serde_json::{Value, json};
    let dir = dataset()?;
    let root = dir.path();
    let mut window: Value = read(root.join("window.json"))?;
    window["actions"] = json!([{"kind":"export"},{"kind":"restart","before_ts_us":990_000}]);
    fs::write(root.join("window.json"), serde_json::to_vec(&window)?)?;
    fs::write(
        root.join("analysis/summary.json"),
        r#"{"processes":[{"start_ts_us":0},{"start_ts_us":1000000}]}"#,
    )?;
    fs::write(root.join("summary.md"), "fixture\n")?;
    let field = root.join("field.json");
    fs::write(&field, r#"{"reconnect_storms":[]}"#)?;
    compare(root, field.to_str())?;
    let burst: Value = read(root.join("burst.json"))?;
    assert_eq!(burst["start_ts_us"], 1_000_000);
    assert_eq!(burst["application_handshake_count"], 1);
    assert_eq!(burst["peak_logo_in_flight"], 0);
    assert_eq!(burst["peak_server_logo_in_flight"], 1);
    assert_eq!(burst["server_export_start_ts_us"], 1_999_900);
    assert_eq!(burst["export_after_restart_seconds"], 1.0099);
    Ok(())
}
