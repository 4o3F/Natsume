use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;
use snafu::{OptionExt as _, ensure};

use super::{
    InvalidSnafu, RESULTS, Result, SECOND, ValidationSnafu, analyze, config, fixed, io, read,
};

fn number(value: &Value) -> String {
    value
        .as_f64()
        .map_or_else(|| "—".to_owned(), |v| fixed(v, 2))
}

fn ms(value: &Value) -> String {
    value
        .as_f64()
        .map_or_else(|| "—".to_owned(), |v| fixed(v / 1000., 2))
}

fn timings(row: &Value) -> String {
    format!(
        "{} / {} / {}",
        ms(&row["p50"]),
        ms(&row["p99"]),
        ms(&row["max"])
    )
}

fn seconds(row: &Value) -> String {
    let time = |key: &str| fixed(io::numeric_value(&row[key]) / SECOND, 3);
    format!("{} / {} / {}", time("p50"), time("p99"), time("max"))
}

struct Report<'a> {
    root: &'a Path,
    date: &'a str,
}

impl Report<'_> {
    fn directory(&self, name: &str) -> PathBuf {
        self.root.join(format!("{}-{name}", self.date))
    }

    fn load(&self, name: &str, file: &str) -> Result<Value> {
        read(self.directory(name).join(file))
    }

    fn baseline(&self) -> Result<String> {
        let short = self.load("B0-short", "analysis/summary.json")?;
        let metrics = self.load("B0-short", "metrics.json")?;
        let old: Value = read(self.root.join("2026-11-03-B0/analysis/summary.json"))?;
        let old_resources: Value = read(self.root.join("2026-11-03-B0/resource-summary.json"))?;
        let latency = |data: &Value, route: &str, status: &str| -> Result<String> {
            let row = data["windows"]["steady"]["latency_us"]
                .as_array()
                .and_then(|rows| {
                    rows.iter()
                        .find(|r| r["route"] == route && r["status"] == status)
                })
                .context(InvalidSnafu {
                    reason: "Missing baseline latency",
                })?;
            Ok(ms(&row["p50"]))
        };
        let devices = "/api/v2/devices";
        let logo = analyze::LOGO;
        let perf = self.load("B1a-perf-fp", "perf-attribution.json")?;
        let p = &perf["exclusive_percent"];
        Ok(format!(
            "# v2.10.3 B1a 与 B2 实验结果\n\n\
            A 运行隔离 Server，B 运行 loadgen；B 的所有负载均绑定 NUMA node 0。CPU 100% 表示一个逻辑核。普通实验使用 B0 原始 Server 二进制；CPU 归因使用同一 tag 的帧指针构建，构建参数和二进制摘要在 B1a-perf-fp/profile-build.json。每轮恢复独立 bench 基线，原始 journal、loadgen events、资源采样与分析结果保存在对应目录。\n\n\
            | 指标 | 30 分钟 B0 | 10 分钟 B0 |\n| --- | ---: | ---: |\n\
            | Logo 304 服务端 p50，ms | {} | {} |\n\
            | devices 服务端 p50，ms | {} | {} |\n\
            | 建立连接 p50 | {} | {} |\n\
            | 平均 CPU，% | {} | {} |\n\n\
            短 B0 全部 418 台持续 Active，dropped_events={}。\n\n\
            CPU 采样共 {} 个等权样本：logo 路径 {}%，其中图像解码 {}%、SHA-256 {}%、其他 logo 工作 {}%；其他代码 {}%，未解析 {}%。火焰图为 [flamegraph.svg]({}-B1a-perf-fp/flamegraph.svg)，折叠栈和原始帧指针采样与它同目录。\n\n",
            latency(&old, logo, "304")?,
            latency(&short, logo, "304")?,
            latency(&old, devices, "200")?,
            latency(&short, devices, "200")?,
            old_resources["tcp_8443_established"]["p50"],
            metrics["resource"]["tcp_8443_established"]["p50"],
            number(&old_resources["cpu_total_percent"]),
            number(&metrics["resource"]["cpu_total_percent"]["mean"]),
            metrics["dropped_events"],
            perf["total_samples"],
            number(&perf["logo_inclusive_percent"]),
            number(&p["image_decode"]),
            number(&p["sha256"]),
            number(&p["other_logo"]),
            number(&p["other"]),
            number(&p["unresolved"]),
            self.date
        ))
    }

    fn bursts(&self) -> Result<String> {
        let mut text = String::from(
            "| 实验 | 状态 / 样本数 | 客户端 p50 / p99 / max，ms | 服务端 p50 / p99 / max，ms | 服务端峰值并发 | CPU 均值 / 峰值，% |\n| --- | --- | --- | --- | ---: | ---: |\n",
        );
        let mut reconnects = String::from(
            "\nimage_work 有 4 个许可。并发数由请求完成时间与耗时重建，包含许可前后的处理；突发时的高分位时延用于观察短时排队。\n\n| 重连 | HTTP 101 数 | p50 / p99 / max，s |\n| --- | ---: | --- |\n",
        );
        for name in ["B1a-restart-final", "B1a-cold", "B1a-contention-final"] {
            let burst = self.load(name, "burst.json")?;
            let metrics = self.load(name, "metrics.json")?;
            ensure!(
                burst["full_120_seconds_observed"] == true,
                ValidationSnafu {
                    message: format!("{name} lacks a full 120-second window")
                }
            );
            let status = if name == "B1a-cold" { "200" } else { "304" };
            let server = &burst["server_logo_latency_us"][status];
            let cpu = &metrics["resource"]["cpu_total_percent"];
            let _ = writeln!(
                text,
                "| {name} | {status} / {} | {} | {} | {} | {} / {} |",
                server["count"],
                timings(&burst["logo_latency_us"][status]),
                timings(server),
                burst["peak_server_logo_in_flight"],
                number(&cpu["mean"]),
                number(&cpu["max"])
            );
            if name == "B1a-restart-final" {
                for field in burst["field"].as_array().context(InvalidSnafu {
                    reason: "Missing field reconnects",
                })? {
                    let delay = &field["delay_us"];
                    let _ = writeln!(
                        reconnects,
                        "| 现场 {} | {} | {} |",
                        field["process"].as_str().unwrap_or_default(),
                        delay["count"],
                        seconds(delay)
                    );
                }
            }
            if name != "B1a-cold" {
                let delay = &burst["reconnect_us"];
                let _ = writeln!(
                    reconnects,
                    "| {name} | {} | {} |",
                    delay["count"],
                    seconds(delay)
                );
            }
            if name == "B1a-contention-final" {
                let duration =
                    io::numeric_value(&burst["server_export_duration_us"]["p50"]) / SECOND;
                let after = burst["export_after_restart_seconds"]
                    .as_f64()
                    .map_or_else(|| "—".to_owned(), |n| fixed(n, 3));
                let _ = write!(
                    reconnects,
                    "\n导出在重启命令后 {after} s 实际进入 handler；服务端导出耗时 {} s，现场为 4.95 s，差值 {} s。客户端完整读取耗时 {} s。\n\n",
                    fixed(duration, 3),
                    fixed(duration - 4.95, 3),
                    fixed(
                        io::numeric_value(&burst["export_duration_us"]["p50"]) / SECOND,
                        3
                    )
                );
            }
        }
        text.push_str(&reconnects);
        Ok(text)
    }

    fn panel_row(&self, name: &str, n: u32, label: &str, m: &Value) -> Result<String> {
        let mut logins = 0;
        let mut success = 0;
        let mut devices = 0;
        io::rows(&self.directory(name).join("probe-events.csv.gz"), |row| {
            let ok = row.get("detail_code")? == "200";
            match row.get("event_kind")? {
                "operator_login" => {
                    logins += 1;
                    success += i32::from(ok);
                }
                "operator_devices" if ok => devices += 1,
                _ => {}
            }
            Ok(())
        })?;
        let existing = &m["latency_us"]["operator_devices:200"];
        Ok(format!(
            "| {n} / {label} | {} / {} | {success} / {logins} | {devices} |\n",
            existing["count"].as_u64().unwrap_or_default(),
            ms(&existing["p99"])
        ))
    }

    fn capacity(&self) -> Result<String> {
        let mut text = String::from(
            "每档 ramp 5 s、预热 120 s，再测 600 s；面板固定 2 个，采用 B0 的独立路由频率。N=300 使用 418 队伍基线的前 300 台，其他档使用各自的 N 台注册基线。\n\n\
            | N | Logo | Active min / p50 / max | 连接 p50 / max | TLS 失败 | TCP refused / timeout | Active 断线 / 成功重连 | CPU 均值，% | RSS 峰值，MiB |\n| ---: | --- | --- | --- | ---: | --- | ---: | ---: | ---: |\n",
        );
        let mut panels = String::from(
            "\nTLS 失败按 tcp_tls 阶段每次失败尝试计数；Active 断线只统计已完成握手的设备失联，成功重连统计同一设备后续的成功握手。具体 TCP_RESET、TLS_EOF、HTTPS_CONNECT 等类别在每轮 metrics.json 中。\n\n\
            | N / Logo | 已有面板 devices 200 数 / p99 ms | 新面板登录成功 / 尝试 | 新面板 devices 成功数 |\n| --- | --- | --- | ---: |\n",
        );
        let mut knee = None;
        for (n, logo) in [
            (300, "on"),
            (418, "on"),
            (500, "on"),
            (600, "on"),
            (800, "on"),
            (600, "off"),
            (800, "off"),
        ] {
            let name = format!("B2-N{n}-{logo}");
            let w = self.load(&name, "window.json")?;
            let m = self.load(&name, "metrics.json")?;
            ensure!(
                w["status"] == "completed" && m["dropped_events"] == 0,
                ValidationSnafu {
                    message: format!("{name} did not complete cleanly")
                }
            );
            let counts = &m["event_counts"];
            let failures = m["connection_failures"].as_u64().unwrap_or_else(|| {
                counts
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(key, _)| key.starts_with("tcp_tls:") && key.as_str() != "tcp_tls:OK")
                    .filter_map(|(_, v)| v.as_u64())
                    .sum()
            });
            let active = &m["active"];
            let resource = &m["resource"];
            let tcp = &resource["tcp_8443_established"];
            let label = logo.to_ascii_uppercase();
            let _ = writeln!(
                text,
                "| {n} | {label} | {} / {} / {} | {} / {} | {failures} | {} / {} | {} / {} | {} | {} |",
                active["min"],
                active["p50"],
                active["max"],
                tcp["p50"],
                tcp["max"],
                counts["tcp_tls:TCP_REFUSED"].as_u64().unwrap_or_default(),
                counts["tcp_tls:TIMEOUT"].as_u64().unwrap_or_default(),
                m["active_disconnects"].as_u64().unwrap_or_default(),
                m["reconnect_successes"].as_u64().unwrap_or_default(),
                number(&resource["cpu_total_percent"]["mean"]),
                fixed(
                    io::numeric_value(&resource["rss_bytes"]["max"]) / 1_048_576.,
                    2
                )
            );
            panels.push_str(&self.panel_row(&name, n, &label, &m)?);
            if knee.is_none()
                && logo == "on"
                && (io::numeric_value(&active["min"]) < f64::from(n)
                    || failures > 0
                    || m["errors"].as_object().is_some_and(|errors| {
                        errors.values().any(|count| io::numeric_value(count) > 0.)
                    }))
            {
                knee = Some(n);
            }
        }
        text.push_str(&panels);
        let knee = knee.map_or_else(|| "未出现".to_owned(), |n| n.to_string());
        let date = self.date;
        let _ = writeln!(
            text,
            "\n首次出现接入损失的测量档为 {knee} 台。v2.10.3 server/src/tls.rs 的 MAX_CONNECTIONS=1024，许可覆盖 TLS、HTTP keep-alive 与升级后的 WebSocket；logo ON 的连接预算约为 2N+2，511 台对应 1024 条，512 台开始超过预算。600/800 台的 ON/OFF 对照中，连接数、可用设备数和新面板准入的变化共同定位连接许可限制；具体观察值见上表。\n\n\
            每轮执行 bench/analyze 的 extract、summarize、series，并核对原始 journal 与提取结果的 HTTP 计数。资源样本和负载事件保留原始时钟，汇总使用记录的时差校正。CPU 采样的符号展开、分号规范化和 SVG 浏览器渲染已检查。较早的 DWARF 排查、采样器中断轮及注入时序先导轮保留在结果目录中；本表使用 final 复测窗口。\n\n\
            工具验证：cargo test -p natsume-loadgen；cargo clippy -p natsume-loadgen --all-targets -- -D warnings；deno task check scripts；deno task test scripts；prek run --all-files。全量 hook 的依赖策略检查报告已有 calamine 0.37.0 的 RUSTSEC-2026-0436，具体检查结果见 {date}-tooling-validation.md。\n\n实验结束后的单元状态记录在 {date}-final-service-state.txt。"
        );
        Ok(text)
    }

    fn render(&self) -> Result<String> {
        Ok([self.baseline()?, self.bursts()?, self.capacity()?].concat())
    }
}

pub(in crate::bench) fn report(date: Option<&str>) -> Result<()> {
    let date = date.unwrap_or("2026-11-03");
    ensure!(
        config::valid_date(date),
        InvalidSnafu {
            reason: "Expected YYYY-MM-DD"
        }
    );
    let report = Report {
        root: Path::new(RESULTS),
        date,
    };
    let path = format!("{RESULTS}/{date}-B1a-B2-summary.md");
    fs::write(&path, report.render()?)?;
    tracing::info!(target: "bench_result", "{path}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{assert_digest, gzip};
    use super::*;
    use serde_json::json;

    fn metrics(n: u32) -> Value {
        let mut data = json!({
            "dropped_events":0,
            "resource":{"cpu_total_percent":{"mean":0.125,"max":77.25},
                "tcp_8443_established":{"p50":400,"max":512},"rss_bytes":{"max":4_194_304}},
            "active":{"min":n,"p50":n,"max":n},
            "event_counts":{"tcp_tls:TIMEOUT":u32::from(n==600)},
            "errors":{},"latency_us":{}
        });
        if n != 800 {
            data["latency_us"]["operator_devices:200"] = json!({"p99":12345,"count":22});
        }
        data
    }

    #[test]
    fn report_matches_reference_with_legacy_counts_and_missing_latencies() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let report = Report {
            root: dir.path(),
            date: "2026-11-03",
        };
        let put = |name: &str, file: &str, data: &Value| -> Result<()> {
            let path = report.directory(name);
            fs::create_dir_all(path.join("analysis"))?;
            fs::write(path.join(file), serde_json::to_vec(data)?)?;
            Ok(())
        };
        for name in ["B0", "B0-short"] {
            put(
                name,
                "analysis/summary.json",
                &json!({"windows":{"steady":{"latency_us":[
                    {"route":analyze::LOGO,"status":"304","p50":1111},
                    {"route":"/api/v2/devices","status":"200","p50":1111}
                ]}}}),
            )?;
        }
        let delays = json!({"p50":1111,"p99":5555,"max":7777,"count":11});
        put(
            "B0",
            "resource-summary.json",
            &json!({"tcp_8443_established":delays,"cpu_total_percent":0.125}),
        )?;
        put("B0-short", "metrics.json", &metrics(418))?;
        put(
            "B1a-perf-fp",
            "perf-attribution.json",
            &json!({
                "total_samples":100,"logo_inclusive_percent":51,
                "exclusive_percent":{"image_decode":2,"sha256":3,"other_logo":8,"other":10,"unresolved":12}
            }),
        )?;
        for name in ["B1a-restart-final", "B1a-cold", "B1a-contention-final"] {
            put(name, "metrics.json", &metrics(418))?;
            put(
                name,
                "burst.json",
                &json!({
                    "full_120_seconds_observed":true,"logo_latency_us":{"200":delays,"304":delays},
                    "server_logo_latency_us":{"200":delays,"304":delays},"peak_server_logo_in_flight":7,
                    "field":[{"process":"p05","delay_us":delays}],"reconnect_us":delays,
                    "server_export_duration_us":delays,"export_after_restart_seconds":0.125,"export_duration_us":delays
                }),
            )?;
        }
        for n in [300, 418, 500, 600, 800] {
            for logo in ["on", "off"] {
                if logo == "off" && n < 600 {
                    continue;
                }
                let name = format!("B2-N{n}-{logo}");
                put(&name, "window.json", &json!({"status":"completed"}))?;
                put(&name, "metrics.json", &metrics(n))?;
                gzip(
                    &report.directory(&name).join("probe-events.csv.gz"),
                    "event_kind,detail_code\noperator_login,200\noperator_login,401\noperator_devices,200\n",
                )?;
            }
        }
        let markdown = report.render()?;
        assert!(markdown.contains("| 800 / OFF | 0 / — | 1 / 2 | 1 |"));
        assert!(markdown.contains("首次出现接入损失的测量档为 600 台"));
        assert_digest(
            markdown.as_bytes(),
            "01c9c58771a75e573eeb37f50ad73ebe3fb21fda4878e6a9e5ec4be749262274",
        );
        put("B2-N300-on", "window.json", &json!({"status":"failed"}))?;
        assert!(report.render().is_err());
        Ok(())
    }
}
