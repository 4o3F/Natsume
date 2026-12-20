//! Exercise the benchmark commands in a private working directory with synthetic data.

use std::{
    fs::{self, File},
    io::{self, Read as _, Write as _},
    path::Path,
    process::{Command, Output},
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::{Value, json};
use snafu::Snafu;
use tempfile::{TempDir, tempdir};

const BASE: i64 = 1_893_546_000_000_000;
const BOOT: &str = "0123456789abcdef0123456789abcdef";
const ACTOR: &str = "11111111-2222-4333-8444-555555555555";
const LOGO: &str = "/api/v2/organizations/{organization_id}/logo";
const CONTROL: &str = "/api/v2/device/control";
const INTERVAL: &str = "2030-01-02T09:00:00+08:00/2030-01-02T14:00:00+08:00";
const EXTRACT: [&str; 5] = ["analyze", "extract", "journal", "--out", "data"];
const CHECK: [&str; 3] = ["check-anonymized", "journal", "data"];

#[derive(Debug, Snafu)]
enum TestError {
    #[snafu(context(false))]
    Fixture { source: io::Error },
    #[snafu(context(false))]
    Json { source: serde_json::Error },
}

fn run(root: &Path, args: &[&str]) -> Result<Output, TestError> {
    Ok(Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(root)
        .arg("bench")
        .args(args)
        .output()?)
}

fn success(root: &Path, args: &[&str]) -> Result<Vec<u8>, TestError> {
    let output = run(root, args)?;
    assert!(output.status.success(), "failed command {args:?}");
    assert_eq!(output.stderr, b"");
    Ok(output.stdout)
}

fn request(actor: &str, status: u16, route: &str) -> String {
    let fields = if actor.is_empty() {
        String::new()
    } else {
        format!(r#" actor_kind="operator" actor_id="{actor}""#)
    };
    format!(
        r#" INFO http_request{{http.request.method="GET" http.route="{route}" http.response.status_code={status}{fields}{fields}}}: HTTP request completed method=GET route={route} status={status} duration_us=833"#
    )
}

fn record(offset: i64, pid: u32, text: impl Into<Value>) -> Value {
    json!({
        "__REALTIME_TIMESTAMP": (BASE + offset).to_string(),
        "_PID": pid.to_string(),
        "_BOOT_ID": BOOT,
        "_HOSTNAME": "fake-host.example.invalid",
        "_MACHINE_ID": "9".repeat(32),
        "_STREAM_ID": "8".repeat(32),
        "_SYSTEMD_INVOCATION_ID": "7".repeat(32),
        "INVOCATION_ID": "6".repeat(32),
        "__SEQNUM_ID": "5".repeat(32),
        "__CURSOR": format!("s=abcdef0123456789;i=42;b={BOOT}"),
        "SYSLOG_IDENTIFIER": if pid == 1 { "systemd" } else { "natsume-server" },
        "MESSAGE": text.into(),
    })
}

fn journal(root: &Path, records: &[Value]) -> Result<(), TestError> {
    let lines = records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(root.join("journal"), lines)?;
    Ok(())
}

fn fixture() -> Result<TempDir, TestError> {
    let temp = tempdir()?;
    let root = temp.path();
    let records = [
        record(-1_000_000, 1, "Started example.service."),
        record(
            0,
            100,
            r#" INFO server_command{mode="server"}: server mode running"#,
        ),
        record(
            100_000,
            100,
            " INFO listener bound listen_address=192.0.2.42:8443",
        ),
        record(200_000, 100, request(ACTOR, 304, LOGO)),
        record(300_000, 100, request(ACTOR, 101, CONTROL).into_bytes()),
        record(
            400_000,
            100,
            r#" WARN HTTP request rejected method=GET route=/api/v2/session code="AUTHENTICATION_FAILED" cause="missing_session_cookie""#,
        ),
        record(
            500_000,
            100,
            r#" WARN School logo could not be read organization_id=45 path=/var/lib/fake/虚构学校.webp error="missing""#,
        ),
        record(600_000, 100, " INFO graceful shutdown completed"),
        record(700_000, 1, "Stopped example.service."),
        record(
            800_000,
            1,
            "Consumed 7h 10min 1.293s CPU time over 2min 18.034s wall clock time, 696.2M memory peak.",
        ),
        record(900_000, 1, "Started example.service."),
        record(
            1_000_000,
            200,
            request("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee", 304, LOGO),
        ),
        record(1_100_000, 200, request(ACTOR, 304, LOGO)),
    ];
    journal(root, &records)?;
    let output = success(root, &EXTRACT)?;
    assert_eq!(output, b"{\"journal_records\":13,\"notes\":4,\"completed\":4,\"rejected\":1,\"processes\":2,\"actors\":2}\n");
    Ok(temp)
}

fn csv(root: &Path, name: &str) -> Result<Vec<Vec<String>>, TestError> {
    let path = root.join("data").join(name);
    let mut text = String::new();
    if path.extension().is_some_and(|ext| ext == "gz") {
        GzDecoder::new(File::open(path)?).read_to_string(&mut text)?;
    } else {
        text = fs::read_to_string(path)?;
    }
    assert!(text.ends_with("\r\n"));
    assert!(!text.replace("\r\n", "").contains('\n'));
    Ok(text
        .lines()
        .skip(1)
        .map(|line| line.split(',').map(str::to_owned).collect())
        .collect())
}

fn summary(root: &Path, flags: &[&str]) -> Result<Value, TestError> {
    let mut args = vec!["analyze", "summarize", "data", "--out", "data/summary.json"];
    args.extend_from_slice(flags);
    success(root, &args)?;
    Ok(serde_json::from_slice(&fs::read(
        root.join("data/summary.json"),
    )?)?)
}

#[test]
fn level_free_snafu_continuations_become_notes() -> Result<(), TestError> {
    let temp = tempdir()?;
    let root = temp.path();
    journal(
        root,
        &[
            record(
                0,
                100,
                r#" WARN TLS handshake rejected error="transport-canary""#,
            ),
            record(1, 100, "Caused by this error:"),
            record(2, 100, "  1: Connection reset by peer (os error 104)"),
            record(3, 100, request(ACTOR, 304, LOGO)),
        ],
    )?;
    success(root, &EXTRACT)?;
    let notes = csv(root, "notes.csv")?;
    assert_eq!(
        notes.iter().map(|row| &row[2]).collect::<Vec<_>>(),
        ["WARN", "", ""]
    );
    assert!(notes.iter().all(|row| row[3] == "other"));
    assert_eq!(csv(root, "requests.csv.gz")?.len(), 1);
    success(root, &CHECK)?;
    Ok(())
}

#[test]
fn stable_aliases_and_lifecycle() -> Result<(), TestError> {
    let temp = fixture()?;
    let root = temp.path();
    let rows = csv(root, "requests.csv.gz")?;
    assert_eq!(
        rows.iter().map(|row| &row[10]).collect::<Vec<_>>(),
        ["operator-1", "operator-1", "", "operator-2", "operator-1"]
    );
    assert_eq!(
        rows.iter().map(|row| &row[1]).collect::<Vec<_>>(),
        ["p01", "p01", "p01", "p02", "p02"]
    );
    assert_eq!(
        &rows[2][6..10],
        ["", "", "AUTHENTICATION_FAILED", "missing_session_cookie"]
    );
    let processes = csv(root, "lifecycle.csv")?;
    assert_eq!(
        processes.iter().map(|row| &row[1]).collect::<Vec<_>>(),
        ["b1", "b1"]
    );
    assert_eq!(processes[0][2], (BASE - 1_000_000).to_string());
    assert_eq!(processes[0][5], (BASE + 700_000).to_string());
    assert_eq!(processes[0][6], "25801.293");
    assert_eq!(processes[0][9], "graceful");
    let notes = csv(root, "notes.csv")?;
    assert_eq!(notes[1][5], "8443");
    assert_eq!(notes[2][4], "org-01");
    Ok(())
}

#[test]
fn summaries_with_and_without_cutoff() -> Result<(), TestError> {
    let temp = fixture()?;
    let root = temp.path();
    let cutoff = "2030-01-02T09:00:00.900000+08:00";
    let report = summary(
        root,
        &[
            "--window",
            &format!("contest={INTERVAL}"),
            "--analysis-end",
            cutoff,
        ],
    )?;
    assert_eq!(
        report["named_windows"],
        json!({"contest": {
            "start": "2030-01-02T09:00:00+08:00", "end": "2030-01-02T14:00:00+08:00"
        }})
    );
    assert_eq!(report["analysis_cutoff"], cutoff);
    for table in ["processes", "reconnect_storms"] {
        assert_eq!(report[table][0]["before_analysis_cutoff"], true);
        assert_eq!(report[table][1]["before_analysis_cutoff"], false);
    }
    let contest = &report["windows"]["contest"];
    assert_eq!(contest["events"], json!({"completed": 4, "rejected": 1}));
    assert_eq!(contest["logo_requests_per_minute"]["count"], 300);
    assert_eq!(contest["logo_requests_per_minute"]["p50"], 0);
    assert_eq!(report["reconnect_storms"][0]["delay_us"]["p50"], 1_300_000);
    assert_eq!(report["reconnect_storms"][0]["counts_per_second"][1], 1);
    assert_eq!(report["processes"][0]["handler_wall_time_us"], 1666);
    assert_eq!(report["processes"][0]["handler_wall_time"][0]["share"], 0.5);
    let unbounded = summary(root, &[])?;
    assert_eq!(unbounded["named_windows"], json!({}));
    assert_eq!(unbounded["analysis_cutoff"], Value::Null);
    assert_eq!(
        unbounded["windows"].as_object().map(serde_json::Map::len),
        Some(3)
    );
    for name in ["all", "p01", "p02"] {
        assert_eq!(unbounded["windows"][name], report["windows"][name]);
    }
    for table in ["processes", "reconnect_storms"] {
        for index in 0..2 {
            assert_eq!(unbounded[table][index]["before_analysis_cutoff"], true);
        }
    }
    success(root, &CHECK)?;
    Ok(())
}

#[test]
fn range_filters_only_minute_counts_and_clean_scan_passes() -> Result<(), TestError> {
    let temp = fixture()?;
    let root = temp.path();
    let range = "2030-01-02T09:00:00.200000+08:00/2030-01-02T09:00:00.300000+08:00";
    for (name, interval) in [("data/series", INTERVAL), ("data/limited", range)] {
        success(
            root,
            &[
                "analyze",
                "series",
                "data",
                "--out",
                name,
                "--series-range",
                interval,
            ],
        )?;
    }
    let rows = csv(root, "limited/minute_routes.csv")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0], ["2030-01-02T09:00:00+08:00", LOGO, "1"]);
    let reconnect = csv(root, "series/reconnect.csv")?;
    assert_eq!(reconnect.len(), 1200);
    assert_eq!(reconnect[1][2], "1");
    assert_eq!(reconnect, csv(root, "limited/reconnect.csv")?);
    let cdf = csv(root, "series/latency_cdf.csv")?;
    assert_eq!(cdf.len(), 101);
    assert_eq!(cdf[0][2], "0.0");
    assert_eq!(cdf[100][2], "1.0");
    assert_eq!(cdf, csv(root, "limited/latency_cdf.csv")?);
    assert_eq!(
        success(root, &CHECK)?,
        b"PASS: no inventoried sensitive values found\n"
    );
    Ok(())
}

#[test]
fn pid_reuse_missing_stops_and_decreasing_timestamps() -> Result<(), TestError> {
    let temp = tempdir()?;
    let root = temp.path();
    let message = request("", 304, LOGO);
    let mut records = [
        record(0, 100, message.clone()),
        record(1, 200, message.clone()),
        record(2, 200, message),
    ];
    records[2]["_BOOT_ID"] = json!("abcdefabcdefabcdefabcdefabcdefab");
    journal(root, &records)?;
    success(root, &EXTRACT)?;
    let rows = csv(root, "lifecycle.csv")?;
    assert_eq!(
        rows.iter().map(|row| &row[1]).collect::<Vec<_>>(),
        ["b1", "b1", "b2"]
    );
    assert_eq!(
        rows.iter().map(|row| &row[9]).collect::<Vec<_>>(),
        ["replaced_without_stop", "boot_changed", "log_end"]
    );
    assert!(rows.iter().all(|row| row[5].is_empty()));
    records.reverse();
    journal(root, &records)?;
    assert_eq!(run(root, &EXTRACT)?.status.code(), Some(1));
    assert_eq!(csv(root, "requests.csv.gz")?.len(), 1);
    Ok(())
}

#[test]
fn planted_gzip_leaks_are_counted_without_echoing_values() -> Result<(), TestError> {
    let temp = fixture()?;
    let root = temp.path();
    let directory = root.join("data/nested");
    fs::create_dir(&directory)?;
    let mut leak = format!(
        "{ACTOR}\nfake-host.example.invalid\norganization_id=45\n/var/lib/fake/虚构学校.webp\n192.0.2.42\n{{\"school\":\"\\u865a\\u6784\\u5b66\\u6821\"}}\n{BOOT}\ns=abcdef0123456789;i=42\n"
    );
    for digit in ["9", "8", "7", "6", "5"] {
        leak.push_str(&digit.repeat(32));
        leak.push('\n');
    }
    let file = File::create(directory.join("planted.csv.gz"))?;
    let mut gzip = GzEncoder::new(file, Compression::default());
    gzip.write_all(leak.as_bytes())?;
    gzip.finish()?;
    let output = run(root, &CHECK)?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stderr, b"");
    let hits: Value = serde_json::from_slice(&output.stdout)?;
    for kind in [
        "actor_id",
        "_HOSTNAME",
        "organization_id",
        "filesystem_path",
        "non_ascii",
        "ip_address",
        "listen_host",
        "_BOOT_ID",
        "_MACHINE_ID",
        "_STREAM_ID",
        "_SYSTEMD_INVOCATION_ID",
        "INVOCATION_ID",
        "__SEQNUM_ID",
        "__CURSOR",
    ] {
        assert!(
            hits[kind].as_u64().is_some_and(|count| count > 0),
            "Missing category {kind}"
        );
    }
    assert_eq!(hits["__CURSOR"], 2);
    assert_eq!(hits["non_ascii"], 8);
    for secret in [ACTOR, "fake-host.example.invalid", BOOT] {
        assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    }
    Ok(())
}

#[test]
fn invalid_options_fail_before_opening_dataset() -> Result<(), TestError> {
    let temp = tempdir()?;
    let window = format!("a={INTERVAL}");
    for (command, flags, expected) in [
        (
            "summarize",
            &[
                "--window",
                "bad=2030-01-02T14:00+08:00/2030-01-02T09:00+08:00",
            ][..],
            "start must be before end",
        ),
        (
            "summarize",
            &["--analysis-end", "garbage"],
            "Invalid timestamp",
        ),
        (
            "summarize",
            &["--window", &format!("all={INTERVAL}")],
            "Reserved window name",
        ),
        (
            "summarize",
            &["--window", &window, "--window", &window],
            "Duplicate window name",
        ),
        ("series", &[], "--series-range"),
        ("extract", &["--out=bad"], "Unsupported option"),
        (
            "series",
            &["--series-range", INTERVAL, "--window", "all=bad"],
            "Reserved window name",
        ),
    ] {
        let mut args = vec!["analyze", command, "missing", "--out", "output"];
        args.extend_from_slice(flags);
        let output = run(temp.path(), &args)?;
        assert_eq!(output.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{expected}"
        );
        assert!(!temp.path().join("output").exists());
    }
    Ok(())
}

#[test]
fn malformed_inputs_do_not_reveal_message_or_metadata() -> Result<(), TestError> {
    let temp = tempdir()?;
    let root = temp.path();
    for input in [
        r#"{"MESSAGE":"private-canary""#.to_owned(),
        record(0, 100, "WARN HTTP request rejected route=/private-canary").to_string(),
        record(0, 100, "WARN actor_id=private-canary actor_id=other").to_string(),
    ] {
        fs::write(root.join("journal"), input)?;
        let output = run(root, &EXTRACT)?;
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stdout, b"");
        assert_eq!(output.stderr, b"Analysis failed; check arguments, permissions and input format. Regenerate the command's outputs before use.\n");
    }
    fs::write(root.join("journal"), r#"{"MESSAGE":"private-canary""#)?;
    let output = run(root, &CHECK)?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    assert_eq!(
        output.stderr,
        b"Anonymization check failed; check arguments, permissions and input format.\n"
    );
    Ok(())
}

#[test]
fn journal_numbers_and_byte_coercion_match_javascript() -> Result<(), TestError> {
    let temp = tempdir()?;
    let root = temp.path();
    let mut first = record(0, 100, "INFO database ready");
    first["__REALTIME_TIMESTAMP"] = Value::Null;
    first["_PID"] = json!(100.0);
    let bytes: Vec<_> = request("", 200, "/api/v2/devices")
        .bytes()
        .map(|byte| i32::from(byte) - 256)
        .collect();
    let mut second = record(1, 100, bytes);
    second["__REALTIME_TIMESTAMP"] = json!("1.5");
    journal(root, &[first, second])?;
    success(root, &EXTRACT)?;
    let lifecycle = csv(root, "lifecycle.csv")?;
    assert_eq!(lifecycle.len(), 1);
    assert_eq!(&lifecycle[0][2..5], ["0", "0", "1.5"]);
    let report = summary(root, &[])?;
    assert_eq!(report["windows"]["all"]["bounds_ts_us"], json!([1.5, 2.5]));
    assert_eq!(report["windows"]["p01"]["events"]["completed"], 1);
    Ok(())
}

#[test]
fn checker_preserves_metadata_and_utf16_filename_order() -> Result<(), TestError> {
    let temp = tempdir()?;
    let root = temp.path();
    let data = root.join("data");
    fs::create_dir(&data)?;
    fs::write(
        root.join("journal"),
        r#"{"Z":"192.0.2.9","B":"/tmp/test","A":"中文","_BOOT_ID":"boot-canary","_HOSTNAME":"host-canary"}"#,
    )?;
    let mut gzip = GzEncoder::new(File::create(data.join(".gz"))?, Compression::default());
    gzip.write_all("192.0.2.9 /tmp/test 中文".as_bytes())?;
    gzip.finish()?;
    fs::write(data.join("\u{10000}"), "boot-canary")?;
    fs::write(data.join("\u{e000}"), "host-canary")?;
    let output = run(root, &CHECK)?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"{\"ip_address\":1,\"filesystem_path\":1,\"non_ascii\":2,\"_BOOT_ID\":1,\"_HOSTNAME\":1}\n");
    Ok(())
}

#[test]
fn literal_separator_and_malformed_csv_are_rejected() -> Result<(), TestError> {
    let temp = fixture()?;
    let root = temp.path();
    let output = run(
        root,
        &["analyze", "--", "extract", "journal", "--out", "bad"],
    )?;
    assert_eq!(output.status.code(), Some(1));
    assert!(!root.join("bad").exists());
    for invalid in ["ts_us,process\r\n1\r\n", "ts_us,process\r\n1,\"p01\r\n"] {
        let mut gzip = GzEncoder::new(
            File::create(root.join("data/requests.csv.gz"))?,
            Compression::default(),
        );
        gzip.write_all(invalid.as_bytes())?;
        gzip.finish()?;
        let output = run(root, &["analyze", "summarize", "data", "--out", "out"])?;
        assert_eq!(output.status.code(), Some(1));
        assert!(!root.join("out").exists());
    }
    Ok(())
}
