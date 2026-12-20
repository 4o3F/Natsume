# 双机实验命令

在仓库根目录执行 `cargo xtask bench`，后接下表中的子命令。工作站需要能用 SSH 访问配置中的两台主机。实验主机上的安装目录、服务和快照准备步骤见 [双机实验编排](../../../../bench/run/README.md)。

| 原入口 | 子命令 | Rust 实现 |
| --- | --- | --- |
| `run.ts`、`actions.ts` | `run <config.toml>` | `runner.rs` 管理实验目录和运行状态，`clock.rs` 校时，`actions.rs` 启动负载并执行定时操作 |
| `prepare.ts` | `prepare <N> <config.toml>` | `remote.rs` 的 `prepare`，N 可选 500、600、800、1200 |
| `bootstrap.ts` | `bootstrap <config.toml>` | `remote.rs` 的 `bootstrap`，两条 SSH 连接通过管道传递密文 |
| `symbols.ts` | `symbols <mode> <config.toml>` | `remote.rs` 的 `symbols`，模式可选 `on`、`off`、`on-fp` |
| `summary.ts` | `summary <directory>` | `summary.rs` 根据已有分析结果和原始记录重新生成指标、活动设备数、完整性检查和摘要 |
| `compare.ts` | `compare <directory> [field.json]` | `compare.rs` 的 `burst` 计算 120 秒窗口，`compare` 写入文件并输出不含曲线的 JSON |
| `report.ts` | `report [YYYY-MM-DD]` | `report.rs` 的 `Report` 组装基线、突发和容量表格，默认日期为 `2026-11-03` |
| `perf.ts` | `perf <directory> [flamegraph-directory]` | `perf.rs` 的 `analyze` 和 `attribution` 生成火焰图及归因统计 |

`config.ts` 的配置校验由 `config.rs` 的 `parse` 执行。共享的 shell 引号转义、场景生成、事件时间校正和分位数计算在 `mod.rs`。TOML 解析保留路由顺序，JSON 读取启用浮点数往返精度，写入使用与日志分析共用的数字格式。

`run` 创建独占结果目录。完成采集后，它在进程内依次调用 `analyze::experiment` 中的提取、汇总、时间序列计算，再执行 `summary`。仅 `compare` 合并独立的导出事件。录制 CPU 样本时，省略 `call_graph` 使用帧指针。为兼容原输出，`perf` 追加到摘要的录制参数仅在配置明确指定 `fp` 时显示帧指针。

本工具复用工作区的 Tokio，在等待 SSH 和定时操作时处理 Unix 的 SIGINT、SIGTERM 或 Windows 的 Ctrl+C。收到信号后取消当前子进程，随后执行清理。错误保留底层来源，终端不输出原始 TOML、SSH 标准错误、负载日志或引导会话内容。TOML 语法错误统一显示 `Invalid experiment TOML`。

## 验证

`config_test.ts` 的参数校验、主机、版本、场景、时间校正和分位数用例在 `tests.rs`，性能标题与调用栈分类在 `perf.rs`。`sample_test.ts` 的采样和重启用例在 `actions.rs`，采样间隔取自采样器的单调时钟。`clock.rs` 覆盖最短往返时间、并列样本和重新校时。`xtask/tests/bench_run.rs` 在 Linux 上通过本地 SSH 替身验证目录保护、收集、停止服务、引导清理及符号切换。

以下检查在 Linux 上通过，Windows 目标为 `x86_64-pc-windows-msvc`。

```sh
cargo fmt --all --check
cargo clippy -p xtask --all-targets --all-features --locked -- -D warnings
cargo test -p xtask --locked
cargo check -p xtask --target x86_64-pc-windows-msvc --all-targets --all-features --locked
cargo clippy -p xtask --target x86_64-pc-windows-msvc --all-targets --all-features --locked -- -D warnings
```

对照 TypeScript 的合成输入，Linux 和 Windows 可执行文件生成的摘要、比较和报告逐字节一致。历史实验中，37 份摘要和 36 份比较逐字节一致。两版都拒绝了另外 4 份摘要和 5 份比较，涉及记录缺失、采样不足、CSV 行不完整或找不到重启后的进程。历史报告缺少两轮指定名称的复测数据，成功路径使用完整窗口的副本组合验证。远程执行通过本地替身比对参数和脚本，未连接实验主机。
