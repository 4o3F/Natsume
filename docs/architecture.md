# Natsume V2 目标架构与实施计划

> 状态：`ACCEPTED TARGET` 基线日期：2026-08-28 Session/Home 修订：2026-09-07；GNOME 原生双会话，以 foreground_target 选择等待界面或比赛桌面 平台扩展修订：2026-10-19；统一包布局、持久打印队列与离线队伍拍照，见第 17、23 节 适用范围：Natsume V2 及后续单赛事平台目标 实施策略：既有工位控制基线采用预发布 flag day；平台扩展按独立工作包增量实施，不自动改变已部署契约

本文是仓库中唯一的人工维护架构权威。它同时定义目标系统、模块所有权、安全边界、Device Control 状态模型、目标数据库和实施顺序。部署文档落实配置和维护要求；文档入口见[文档索引](README.md)。Client 必需的运行环境见 [Client 运行环境要求](client-environment.zh-CN.md)；镜像实现、发行版适配和目标机器验收由镜像项目负责。

本文定义目标状态，交付情况以实现和验收证据为准；代码与目标的差异属于待实施债务。

## 1. 权威来源与阅读规则

各类事实只有一个权威来源：

| 事实 | 权威来源 |
|---|---|
| 产品边界、组件职责、数据所有权、安全和实施顺序 | 本文 |
| Device Control wire 字段、field number、presence 与 descriptor | `crates/natsume-workstation-protocol/proto/*.proto` |
| HTTP JSON 的精确字段与表示 | Server HTTP DTO、Serde 实现与 Specta 生成的 TypeScript |
| 本地 IPC 的精确接口 | `crates/natsume-workstation-ipc` 与 D-Bus introspection |
| SQLite 物理表、列、索引与约束 | `crates/natsume-server/diesel/{business,journal}/migrations/` 中各数据库按顺序应用的完整 migration 序列 |
| Diesel 生成类型 | `crates/natsume-server/diesel/{business,journal}/schema.rs`，必须由对应数据库的 migration 重建 |
| Operational event种类、字段白名单与持久化编码 | `crates/natsume-server/src/journal/event.rs` 及其 `event/{contract,types,payload}.rs`；HTTP表示仍以DTO与生成类型为准 |
| Device Control `error_code` 字段与开放token语法 | `crates/natsume-workstation-protocol/proto/*.proto` 与 `crates/natsume-workstation-protocol` |
| HTTP公开错误码与status映射 | Server HTTP adapter 与实际 HTTP 测试 |
| 本地IPC typed失败 | `crates/natsume-workstation-ipc` 与各IPC adapter |
| 构建、依赖和发布版本 | `xtask/`、Cargo 和 pnpm 配置、工具版本清单、打包配置与锁文件 |

当前 workspace 索引见 [crates/README.md](../crates/README.md)。XLSX 解析、输入类型和模板归 Server Import 内部，学校 Logo 文件与图像处理归 Server Contest 内部。

规则：

1. 不在第二个 Markdown 文件建立并行架构 authority；PRD 与验证材料引用本文，历史实验不覆盖当前目标语义。
2. Proto 和 migration 是机器可执行契约，但不能自行创造与本文相反的业务语义。
3. 生成代码不能手工编辑。
4. 工位 Device Control 的 migration、Rust adapter、HTTP DTO 或 Web 代码若仍表达 Command、Token、Bundle 或 Observed 旧模型，均视为同步债务。
5. 既有 V2 预发布 flag day 的字段删除、编号压紧规则只适用于该基线，不构成后续平台扩展修改已部署协议或丢弃数据的授权。
6. 历史 flag day 的中间提交不得进入部署包或形成双协议、双 authority、双 schema fallback；后续平台工作包须独立可审阅、可验证，保留现有运行契约。

HTTP DTO 使用 `#[derive(specta::Type)]` 自动收集并导出 TypeScript，不集中维护类型注册表，也不维护平行的 OpenAPI 文档。导出入口为 `export-typescript`，`cargo xtask api` 生成并格式化 Web 类型，CI 检查重新生成的差异。HTTP 方法、路径、认证、状态码和业务校验由实际 adapter 与 HTTP 测试约束；Web 使用明确的具名 HTTP 调用函数，生成类型不承担路由生成或运行时校验。Specta 自动收集需要宏生成的 `unsafe` 初始化函数，Server 仅允许这项生成代码例外，Server 手写 `unsafe` 仍禁止；Windows 打印端仅在 `natsume-print-client/src/backend/` 内允许经隔离、标明安全条件的必要原生接口调用，其他模块继续遵守 workspace 的禁止规则。

## 2. 系统目标与非目标

Natsume 是服务一场现场竞赛的统一运营平台，工位控制目标规模约 500–600 台工作站。 一个 Server 实例只维护当前赛事，不建模多 Event 或跨赛事业务历史。 工位控制、打印、队伍照片是独立领域，共享名单事实，不共享执行生命周期或控制 authority。

系统必须提供：

1. 固定 XLSX 全量导入学校、队伍、Seat、DOMjudge Account 与密码。
2. Device 注册、人工审核、启用、禁用、撤销和重新部署。
3. 现场 Seat→Device Binding。
4. Server Desired State 与 Client Actual State 的持续收敛。
5. Gateway credential 签发、Caddy 配置和 DOMjudge 自动登录。
6. Runtime Config、图形 Session 和 contestant Home 控制。
7. admin/viewer Operator、Web Panel、best-effort可观测性和恢复证据。
8. 网络中断与单进程重启后的确定性恢复。
9. 身份、秘密、证书或本地状态不可证明安全时 fail closed。
10. DOMjudge 入口的持久异步打印队列、空闲 Windows Client 主动领取及提交时排队快照。
11. 首次联网初始化后可离线运行的 Windows 队伍拍照、重照确认、签名交付与当前成品管理。

第 7–14 节定义工位 Device Control，第 23 节定义打印与拍照。

系统明确不提供：

- 多 Server 高可用、分布式共识或多写数据库；
- 多赛事并存、Event timeline 或历史配置快照；
- 通用远程命令、shell、文件管理、任意 systemd 控制；
- 通用 resource/plugin marketplace；
- 动态 JSON/`Any` 控制协议；
- ACME、TOFU 或跳过证书校验的开发回退；
- 对工作站本地 root、物理攻击者或固件篡改的防护；
- 自动 Device merge/split 或静默身份迁移；
- 多桌面环境同时支持；
- 可编辑角色和权限策略；
- 保证无损、不可篡改或可作事务证据的业务审计账本；§16.3的operational event journal仅提供有损的诊断历史；
- 将 UI 遮罩、会话切换或 Caddy 状态页当作强隔离边界。

## 3. 核心设计原则

### 3.1 Authority 明确

Server committed truth、Server Intent、Client Input、Concrete Target 和 Client Actual 是不同事实。任何一层都不能被另一层的消息隐式推进。

### 3.2 完整状态代替操作投递

工位 Device Control 没有 Command delivery plane。远控效果由完整 Desired State 持续收敛，不保存 queued、in-flight、Ack、outcome unknown 或投递历史。

Operator HTTP Target 提交保留去重 receipt：只记录规范化请求、操作者和已提交的逐设备结果， 不记录 Client 执行、投递、Ack 或历史进度。它保证网络重试不再次推进 terminate/reset epoch。

### 3.3 业务纵向组件化

每项业务拥有自己的规则、数据库访问、事务、Operator 操作和查询。Transport 与 Actor 只调度组件，不理解组件内部状态。

### 3.4 静态类型和静态组合

所有资源在编译期可见。新增 Device Control 资源必须同时增加 Rust 类型、Proto 字段、组件实现、验证和测试。禁止字符串资源名、运行时 downcast、通用 payload 和动态注册表。 独立打印／照片组件使用自身 typed 契约，不为复用控制框架而加入 Device Proto 或 DeviceActor。

### 3.5 Crash-safe、幂等、可重放

每个成功 wire barrier 必须晚于它证明的 durable fact。重复的完整状态不得重复分配 identity、Binding、证书或副作用。

### 3.6 KISS 与 YAGNI

- trait 统一同类生命周期，不统一语义不同的业务；
- static dispatch 优先于 trait object；
- 明确调用优先于宏、tuple magic 或通用执行器；
- 一个资源一个组件，不为每个字段或状态创建组件；
- 没有第二个真实消费者时不创建共享 crate；
- 没有测量瓶颈时不并行组件事务；
- 没有跨组件原子不变量时不创建协调事务。

## 4. 系统上下文与进程

```mermaid
flowchart LR
    Operator[Operator Browser]
    Server[natsume-server]
    Daemon[natsume-device-daemon]
    Helper[natsume-privileged-helper]
    Agent[natsume-session-agent]
    Caddy[Caddy]
    Browser[Managed Browser]
    Judge[DOMjudge]
    PrintBridge[natsume-print-domjudge]
    PrintClient[Windows Print Client]
    PhotoClient[Windows Photo Client]

    Judge -->|Print script| PrintBridge
    PrintBridge -->|Register and upload HTTPS| Server
    PrintClient -->|Pull and report HTTPS| Server
    PhotoClient -->|Confirmed results HTTPS| Server
    PhotoClient -.->|Signed package import| Operator
    Operator -->|HTTPS| Server
    Daemon <-->|Pinned WSS| Server
    Daemon -->|Typed system D-Bus| Helper
    Daemon <-->|Typed local IPC| Agent
    Daemon -->|Validated config and reload| Caddy
    Browser -->|Loopback HTTPS| Caddy
    Caddy -->|Fixed TLS upstream| Judge
```

### 4.1 `natsume-server`

Server 是唯一业务 authority，拥有：

- Operator 账户、会话和角色；
- Contest Seat、Account、Seat→Account mapping 与 Server vault；
- Import preview/commit；
- Provisioning window；
- Enrollment review 与 Device control key；
- Device lifecycle；
- Binding negotiation 与 occupancy；
- Gateway credential generation 与 Origin CA；
- Runtime、Session 和 Home 的 Server target；
- 当前lease的latest Actual与receive-time，仅存在于对应DeviceActor内存；Client Input 经整体校验和组件消费后丢弃；
- Operator HTTP API、Web 静态资源和 Device WSS；
- 打印请求、就绪队列、领取归属、有限尝试与结果；
- 拍照来源授权、当前成品、待处理候选与成果接收。

Server 不直接操作工作站文件、Caddy、图形 Session 或 Home。

### 4.2 `natsume-device-daemon`

Daemon 是工作站系统级协调器，拥有：

- identity-before-credentials 启动；
- control key、Enrollment recovery marker；
- Gateway private key、CSR 与证书 artifact；
- pinned WSS 连接；
- 完整 Client Input/Actual 发布；
- 完整 Server Target 分发；
- 各资源 Client Reconciler；
- Caddy 配置生成、validate、reload 和 LKG；
- 与 Helper、Session Agent 的 typed IPC；
- 离线安全稳态。

Daemon 不把网络字段直接解释成任意路径、UID、unit、命令或配置片段。

### 4.3 `natsume-privileged-helper`

Helper 只提供封闭的 root capability：

- 读取固定硬件身份来源；
- 对固定 waiting/contest 角色执行受限 Session 查询、激活和恢复，仅对 contest 执行 Home 操作；
- 对固定目录和固定 policy 执行必要的特权文件操作。

Helper 不联网，不持有 DOMjudge 密码、control private key、Gateway private key 或 Server trust decision，不接受任意 shell、路径、UID、unit 或环境变量。

### 4.4 `natsume-session-agent`

waiting 使用发行版官方 GNOME Kiosk 的原生 Wayland 会话（当前入口 `gnome-kiosk-script-wayland`），contest 使用完整 GNOME（`ubuntu-wayland`）。Agent 由 Kiosk 的 `org.gnome.Kiosk.Script.service` 启动，包内固定 drop-in 将 ExecStart 指向 Agent，并限制为 waiting 用户。Agent 拥有：

- 普通等待时的全屏静态占位：本期默认纯黑色块，也可由镜像随包提供单张 ICPC logo，缺图时回退纯黑；
- 既有部署 Binding 窗口；
- Binding pending状态；
- 未绑定、不可继续或本地 IPC 失联时的只读诊断展示与离线二维码；
- 窗口生命周期、首帧就绪和 UI lease。

等待占位复用现有 Slint/Skia 渲染能力，保持一个随窗口尺寸变化的无装饰全屏窗口。普通等待、重置和恢复期间均可显示同一占位，不要求动态文案、进度条或动画；详细状态由 Panel/Actual 展示。

Agent 不连接 Server，不管理 Caddy，不读取 credential；不自行启动或控制用户服务。“显示等待界面 / 显示比赛桌面”由 Daemon 通过 Helper 激活 waiting/contest 实现，不调用桌面 Lock/Unlock，也不向 Agent 发送会话切换命令。失联撤销 Binding 输入并保留占位，不能隐藏窗口暴露可操作桌面。

GNOME Kiosk 的用户服务是 Agent 的唯一启动与重启所有者；不同时使用全局 XDG Autostart、Agent RegisterClient 或另一个 keeper。服务配置 `Restart=always`、1 秒间隔及 60 秒内最多 5 次启动。Daemon 根据连续展示故障观测冷却至少 60 秒，再请求 Helper 自动重建 waiting；任何可信的就绪观测均结束该连续故障区间。Helper 持有本次 boot 最多一次的恢复预算，不因 lease 更新或服务重启而重置。再次失败报告展示不可用，等待维护；不终止 contest 或重启 GDM。若捕获的旧 waiting 已消失且 GDM 已自动建立唯一、健康的新 waiting，Helper 复用它并完成持有的恢复窗口，保留已消耗预算，不追杀 replacement。waiting readiness 核对 SessionManager 与 Kiosk，contest 核对 SessionManager 与 Shell；两边还需同一 compositor 的 Wayland 协议响应及有效输出；前台额外核对电源和输入能力。Agent 的当前首帧与 lease 仍是独立必要条件，显示尺寸改变时撤销旧帧并等待实际重绘。

### 4.5 Caddy、Browser 与 DOMjudge

Caddy 只负责本机数据面：

- 固定 loopback HTTPS origin；
- 加载 Server 授予的 Gateway leaf；
- BLOCKED 503响应；
- 代理固定 HTTPS DOMjudge upstream；
- 只在 `/login` 注入`X-DOMjudge-Login`和base64编码的`X-DOMjudge-Pass`；
- 在 `/api/*` 注入当前 Binding 的 HTTP Basic Authorization（base64 编码的 `username:password`），覆盖请求自带的 Authorization，并清除 `X-DOMjudge-*` 登录头；API 权限仍由 DOMjudge 按队伍身份判断；
- 其他 route 不注入 credential。

Runtime Config 的 DOMjudge HTTPS origin 只由Server部署配置提供和修改，不暴露 Operator HTTP/Web mutation。它不能改变Control Endpoint、Server trust root或Gateway hostname；这些都是部署期不可远程修改的bootstrap参数。

## 5. 信任、身份与秘密

### 5.1 信任边界

| 边界 | 认证 | 失败策略 |
|---|---|---|
| Operator → Server | 数据库中的 Operator session 与固定角色 | 拒绝，按可观测性规则记录诊断结果 |
| Device → Server | 固定信任根的 TLS 1.3、单次随机挑战和 ML-DSA-65 设备签名 | protobuf 前后均 fail closed |
| Daemon → Helper | system D-Bus policy + 封闭方法 | 拒绝，不降级 |
| Agent ↔ Daemon | 总线调用者 PID/UID + 精确 waiting boot/session + typed IPC | stale Session/lease 失效 |
| Browser → Caddy | loopback HTTPS | BLOCKED 或不可用 |
| Caddy → DOMjudge | 固定 HTTPS upstream | 非 TLS、验证失败或配置不完整时 BLOCKED |

### 5.2 Machine identity

Machine Hardware ID 是自然键和路由证据，不是认证凭据。

Client 使用固定三个来源：

1. DMI system UUID；
2. DMI motherboard serial；
3. 第一块 system disk serial。

经过固定 normalization、placeholder 拒绝和 2-of-3 判定后，以 Helper 内固定的 Natsume 命名空间 `de1ae196-317f-5204-880f-0b5256c98ce6` 派生 UUIDv5。该常量由 `UUIDv5(NAMESPACE_URL, "urn:natsume:machine-hardware-id:v1")` 固定，不能随版本或部署改变；相同硬件证据跨部署得到相同 Hardware ID。配置和本地 IPC 不接收站点 UUID，identity.json 只保存 machine_hardware_id。原始 serial 不发往 Server、不写日志、不进入 fixture。Enrollment wire 只携带派生 Hardware ID 外层 proof context和 aggregate `MEDIUM`/`STRONG` advisory quality。

无法形成 quorum 时必须停止 identity-bound adapter 初始化；不得读取旧 credential 后猜测身份。

### 5.3 PKI

存在两个不同的根：

| 根 | 私钥位置 | 用途 |
|---|---|---|
| Control Root | 离线，不在运行中 Server | 签发 Server TLS leaf |
| Local Origin CA | Server 私有状态目录 | 在 Active Session 中签发每台 Device 的 Gateway leaf |

Server TLS leaf 必须包含部署实际 Control Endpoint 的 IP-SAN。Server 只读取离线提供的 leaf/key，不自签、不自动生成回退。部署方可显式运行随包提供的 `natsume-server-setup` 生成或导入这些材料，这是部署操作而非 Server 回退；Control Root 私钥默认不落盘，不进入服务目录。

### 5.4 秘密边界

秘密包括：

- Operator password、session cookie、邀请注册 token 和密码重置 token；
- Server vault master key；
- DOMjudge password；
- Device control private key；
- Gateway private key；
- Server TLS private key；
- Local Origin CA private key。

秘密不得进入：

- 普通 `Debug`、日志、trace、metric；
- HTTP 普通响应；
- Client Input 或 Actual State；
- Client 通用 target journal；
- 错误 source chain；
- 命令行参数、环境变量或包管理脚本。

Server vault 使用 application-level XChaCha20-Poly1305 current-fact 加密；`accounts` 是 vault row 的父表。Client credential 依赖 root-owned 严格权限文件、原子写入与目录权限。

## 6. 领域 authority 与数据所有权

| 事实 | Owner | 备注 |
|---|---|---|
| Organization、Team、Seat、Account、Seat→Account | Contest/Import Component | Import 唯一修改者 |
| Account password ciphertext/revision | Contest/Import + Vault | plaintext 只存在于短生命周期内存 |
| Device lifecycle | Device Component | enabled/disabled/revoked |
| Pending Enrollment review | Device Component memory registry | 仅当前WSS连接有效，Server生成`review_id`供Panel定位 |
| Device control key | Device Component | activation事务后才是durable authority，和Gateway解耦 |
| Gateway generation/grant | Gateway Component | 每 Device 至多一个 current generation |
| Binding negotiation/occupancy | Binding Component | Binding ID 是每次 occupancy 的 UUID |
| Runtime Config | Runtime Config Component | 当前 DOMjudge HTTPS origin |
| Session target | Session Control Component | foreground target + terminate epoch |
| Home target | Home Component | reset epoch |
| Power target | Power Component | shutdown epoch 与服务器绝对 deadline；`device_power_targets` |
| Target 提交 receipt 与事务协调 | TargetSubmission Component | receipt 与 Session/Home/Power mutation 原子提交；各目标表仍由所属组件写入 |
| 当前lease的latest Actual与receive-time | DeviceActor memory | fresh snapshot；Input消费后丢弃，重连或重启后必须重报 |
| Active control lease | DeviceActor | 只在内存，不持久化 |
| 打印请求、队列及执行尝试 | Print Component | durable；领取原子化，旧尝试报告不得推进新尝试 |
| 打印系统任务及设备观察 | Print Client | 队列、Job ID 与精确尝试标签 |
| 拍摄组、已知收图、候选及现场确认 | Photo Client local workspace | 离线持久化，确认绑定具体队伍与图片 |
| 当前照片、待处理候选及照片接收结果 | Photo Component | 与当前名单核对，不按导入时间静默覆盖 |
| 新业务客户端授权 | 对应 Print／Photo 边界 | 独立、最小权限，不复用工位 key 或管理员会话 |

Import 不修改 Binding，不创建远端操作，不产生 Device I/O。Binding 和 Gateway 互不授予对方 authority。Client Input 和 Actual 都是不可信报告。

## 7. Device Control 统一状态模型

所有 Active 资源遵守：

```text
ConcreteTarget = Resolve(ServerIntent, ClientInput)
ActualState    = Reconcile(ConcreteTarget)
```

其中：

- `ServerIntent` 是组件内部的完整 Server truth/policy 视图；
- `ClientInput` 是 Client 对当前协商 generation 的不可信输入；
- `ConcreteTarget` 是 Server 给 Client 的完整精确目标；
- `ActualState` 是 Client Reconciler 应用、验证并重新采样后的事实。

Actual State 不进入当前 `Resolve`。当 Actual 需要推动 Server lifecycle 时，组件内部的 Intent Policy 产生 typed transition：

```text
NextServerIntent = DeriveIntent(ServerTruth, Policy, ActualState)
```

transition 必须先提交，再从新 truth 重新 Resolve。不得从提交前推测下一 Target。

### 7.1 四个 wire plane

Server 完整快照：

```text
ServerStateSnapshot
  intent: ServerIntentState
  target: ConcreteTargetState
  waiting: optional WaitingAnnouncement
  incidents: optional IncidentBoard
```

Client 完整快照：

```text
ClientStateSnapshot
  input: ClientInputState
  actual: ActualState
  environment: optional WorkstationEnvironment
  incident_revision: int64
```

规则：

- 每帧 replace latest，不是 delta；
- 缺字段表达协议定义的 exact absence，绝不继承旧帧；
- `ConcreteTargetState` 和 `ActualState` 的资源字段语义校验后必须完整；
- Unit-input 资源不伪造空 Intent/Input wire message；
- 无全局 snapshot revision、configuration clock 或 resource version；
- 关联使用资源自己的 `credential_id`、`negotiation_id`、`binding_id`、`credential_revision` 和 epoch；
- 重复相同状态必须是 no-op。

### 7.2 Level 与 Transition

Level 持续要求 exact convergence：

- Gateway leaf；
- Binding access；
- Runtime Config；
- Session 前台选择（`foreground_target`：waiting 显示等待界面，contest 显示比赛桌面）。

Transition 通过单调 epoch 表达需要至少执行一次的目标：

- terminate Session；
- reset Home。

Level 和 Transition 都属于 Concrete Target。

## 8. WSS、Enrollment 与 Session lease

### 8.1 Transport

Operator HTTPS 与 Device WSS 共用 Server 监听端口。工作站使用固定的 Control CA 校验服务端证书，TLS 1.3 优先协商混合密钥交换组 `X25519MLKEM768`。控制连接两端启用 `TCP_NODELAY`，及时发送握手和状态消息。工作站控制连接只使用 `/api/v2/device/control` 和唯一的 WebSocket 子协议 `natsume.control.v4`。Server 在升级前拒绝其他版本和混合版本列表。握手和连接建立后每条重组的 Protobuf 消息上限均为 65,536 字节。

`ClientProof.signature` 使用 [FIPS 204](https://csrc.nist.gov/pubs/fips/204/final) 定义的 ML-DSA-65，签名长 3,309 字节。签名上下文为空，直接签署下列字节序列。

```text
"NATSUME-DEVICE-CONTROL-CLIENT-PROOF\0" ||
0x02 ||
UTF-8("/api/v2/device/control") || 0x00 ||
UTF-8("natsume.control.v4") || 0x00 ||
challenge_nonce ||
public_key ||
purpose ||
UTF-8(machine_hardware_id)
```

每条连接只接受一次证明。`challenge_nonce` 是 Server 为本次连接生成的 32 字节随机数，`public_key` 是 1,952 字节的原始公钥。`purpose` 占一个字节，注册为 `0x01`，重连为 `0x02`。机器硬件编号使用规范的 36 字节 ASCII UUID。签名端从本机私钥派生公钥。注册时，Server 使用请求中的 `candidate_public_key` 验签。重连时，Server 按机器硬件编号从数据库选择当前公钥验签，并检查设备状态。

协议库按上述顺序构造签名消息。Daemon 和 Agent 版本、可选的 `client_ip` 和注册证据质量是通过 TLS 上报的辅助信息，不参与签名。`client_ip` 取自本次控制连接的本地地址，缺失表示本次未上报。提供的值必须是合法的 IP 地址，Server 会将映射到 IPv6 的 IPv4 地址还原成 IPv4。

成功升级后：

```text
production WSS route
  → device_control::serve_connection
      → ServerChallenge
      → ClientProof
      → Enrollment flow 或 Resume flow
      → final exact authority/lifecycle check
      → DeviceRegistry attach
      → SessionReady
      → first ClientStateSnapshot
      → Active full snapshots
```

WSS route只移交socket、socket观测的peer IP和进程共享的`Arc<DeviceControl>`，不编排Device、 Provisioning、admission和Registry的中间步骤。`serve_connection`是单条连接的 唯一application orchestration入口；admission的proof、pre-auth和ready barrier都不 泄漏到transport或其他组件。连接期最终只向attach流程交付现有 `ControlAuthority`，不再建立admission ticket、attachment ID或authority generation。

`ServerChallenge` 超时约束当前连接唯一 `ClientProof` 的提交窗口；Enrollment 的存续规则见下节。

### 8.2 Enrollment

Enrollment 只注册 Device control authority，不签发 Gateway credential，不承载 Binding 或业务配置。

连接期Enrollment material：

```text
EnrollmentAttempt
  candidate_public_key
  evidence_quality
```

Server另外从proof context取得Machine Hardware ID和版本信息。Client必须在proof前crash-safe持久化candidate private key，但pending review本身不持久化。Server为Panel生成仅在当前进程和连接内有效的`review_id`。

`PENDING_REVIEW`和`DENIED`都是当前WSS上的状态，不是跨连接authority；没有offline approval、attempt TTL、业务activation deadline或sweeper。Pending期间Client通过WebSocket Ping/Pong证明连接活性，任一端超过固定静默期限即关闭连接，Server同时移除仍未被审批领取的review。

完整规则：

1. Client在发送proof前持久化candidate control key；重连可以继续使用该key，但每条连接都建立全新review。
2. Server先检查candidate public key是否已经是该Machine Hardware ID对应Device的current control key；若是，直接重放已提交authority，不再次审核。
3. 其他Enrollment进入连接期pending review。Provisioning window为open时自动审批新请求及当前在线的待审请求；closed时保留请求等待管理员批准或拒绝。窗口控制自动审批，不阻止创建review。
4. Pending registry以`review_id`保存经过验证的非秘密evidence；同一entry持有一个 进程内一次性完成通知sender，originating connection持有receiver。registry中仍存在该`review_id`就表示 当前连接仍持有该review，它不是authority，也不缓存可能漂移的current Device ID。
5. 自动审批与管理员审批都只能批准当前仍存在的review，原子移除对应 `review_id`；管理员审批不受窗口状态限制。同一进程内的审批串行，并在activation前按evidence中的Machine Hardware ID实时读取current authority。activation完成后通过该entry的一次性通知把结果交回原连接。 连接断开也移除同一个ID，不建立第二个attachment标识，不轮询审批结果。
6. Deny只通知并终止当前连接；需要跨连接封禁时必须建立明确的Device lifecycle/denylist authority，不能复用attempt状态。
7. 连接在activation commit前断开时直接删除pending review；Client重连后重新审核。
8. Control-key replacement在activation commit前保留旧authority和旧lease。
9. activation事务原子创建/更新Device并切换current control key；成功commit是Enrollment唯一持久化分界点，所有外部副作用都发生在其后。
10. activation commit后Server发送只含`device_id`的`EnrollmentAuthority`。
11. Client crash-safe安装新authority manifest后回显exact `EnrollmentAuthority`；Server验证后建立lease并发送`SessionReady`。
12. activation commit后、Client安装前发生断联或Server重启时，Client用同一candidate key重新proof；Server按第2条重放authority。

工作站首次启动时在本机生成 ML-DSA-65 密钥，将私钥以 PKCS#8 DER 格式保存到 `/var/lib/natsume/control/control-key-1.pk8`。同目录的 `manifest.json` 使用格式版本 2，以小写十六进制保存完整公钥。两个文件权限均为 `0600`。每次加载时，Daemon 从私钥派生公钥并核对清单和硬件编号。密钥损坏或清单不匹配时停止启动，保留原文件。

Panel只使用Server生成的`review_id`访问pending registry；该ID不进入Device Proto，也不作为业务恢复状态落库，仅在journal中用于关联review事件。Server重启清空所有pending review并把Provisioning window恢复为closed；未提交的注册请求随Client重连重新进入人工审批。

### 8.3 Resume 与 lease

Resume proof 使用current control key。`serve_connection`让Device Component选出完整 `ControlAuthority`，admission使用其exact public key验签并要求Device为 `enabled`。Enrollment Ready和Resume最终都交付同一`ControlAuthority`表示。

在Registry attach前，`serve_connection`再让Device Component确认该exact authority仍是 current且Device仍为`enabled`。这次复查在`device_control`内关闭proof验证期间发生disable、revoke或control-key replacement的竞态。 复查成功后才使用authority中的`device_id`附着DeviceActor。

每个 Device 同时只有一个 current lease：

- `session_id` 是 Server 生成的 16-byte UUIDv7；
- lease 不落库；
- 新 Attach 原子替换旧 lease；
- 旧 socket 的晚到 frame 因 session fencing 零写入拒绝；
- Client每30秒发送携带当前`session_id`的WebSocket Ping；只有匹配的Pong或合法Server Active frame刷新60秒静默期限；
- Active写入最多等待5秒；写入超时或Server静默超时都结束lease，Client先切换本地数据面为BLOCKED再重连；若无法确认BLOCKED，Daemon失败退出，systemd硬终止Caddy并由其fail-closed bootstrap重启；
- Server restart 使所有 lease 失效。

Device Component持久化最近一次已认证连接的`client_ip`、`server_observed_ip`和 `ip_observed_at_unix_ms`。两端地址和Server记录时间在同一事务内完整替换；Client本次未上报时 清除上次自报值。DeviceActor在当前lease内串行提交，事务复查Enabled状态和current control key， 旧连接、旧密钥及禁用后的连接不能覆盖记录。写入失败保留上次记录和时间并记录诊断日志，不改变 控制authority。记录在断线和Server重启后保留，既有设备未采集时为未知；时间表示地址记录时刻， 不表示最近心跳。地址属于诊断metadata，不参与identity、Target或Actual/convergence判定。

Client首次连接随机等待0～5秒；连接、握手或短暂Active失败后的重试窗口依次为5、10、20、30秒，并在窗口内随机等待（full jitter），单次重试等待上限为30秒。只有进入Active至少60秒后仍收到当前session的合法Pong或有效Server状态，才重置为5秒窗口；TCP/TLS连接成功、等待审核和本地清理耗时均不触发重置。

### 8.4 Freshness barrier

`SessionReady` 后第一条 Active frame 必须是完整、语义有效的 `ClientStateSnapshot`。在它全部通过边界校验前，任何资源组件不得写入业务Input/Target。连接地址诊断记录独立于资源收敛，以已认证连接为采集边界。

Server 随后依次调用所有组件 `ingest`。只有全部组件成功后，当前 Actor 才把 `initial_state_received` 设为 true 并生成完整 `ServerStateSnapshot`。

组件事务彼此独立，因此进程可能在部分组件提交后崩溃。这是允许的：

- 完整 snapshot 已在写入前完成全局 semantic validation；
- 已经提交的组件 transition 必须幂等；
- Server 未发送 Target；
- 新连接重新关闭 freshness barrier；
- Client 重发完整 snapshot 后各组件收敛；
- 已被部分组件处理的旧snapshot不能代替新lease barrier；新连接仍须重报完整snapshot。

系统不要求跨资源原子 snapshot transaction。如果未来出现真实的跨资源原子不变量，应合并相关组件，而不是增加分布式事务协调器。

## 9. 资源语义

### 9.1 Gateway Credential

Gateway Component 管理一个 negotiated resource：

```text
GatewayCredentialIntent  { credential_id }
GatewayCredentialInput   { credential_id, csr? }
GatewayTarget            { credential_id, certificate? }
GatewayActualState       { credential_id?, state, leaf_sha256? }
```

规则：

- 新 Device 通过 fresh barrier 后自动拥有一个 current credential generation；
- Client 为新 generation 生成并持久化全新 private key 和 exact CSR，再发布 Input；
- Input message 缺失表示尚未准备；
- same ID + same CSR 是 replay；
- same ID + different CSR 是 protocol violation；
- same ID + CSR absent 表示当前本地 input 不可恢复，触发 replacement；
- CSR 必须是 DER 编码的 PKCS#10，且携带 ECDSA P-256 public key；Server 必须使用 该 public key 验证 ECDSA-SHA256 CSR 自签名，不接受其他 key 或签名算法；
- Server 忽略 CSR requested subject、SAN、extension 和其他 attribute，完全生成 leaf profile；
- 证书 grant 必须先 durable，再进入 Target；
- current generation 的 grant由 Server 重放，不重新签名；
- 过期、private key/CSR 丢失、Apply/Verify 完成失败或实际 leaf hash 不匹配都走同一个 replacement；
- replacement 即使旧 private key 仍可读也生成新 key/CSR；
- Replacement原子覆盖current generation；旧generation不再保留，也不再成为Target。

Gateway leaf profile 固定为：

- subject 是 empty distinguished name；
- SAN 只包含一个 DNS name，值为部署配置的 `gateway_hostname`；
- `CA=false`，Key Usage 只包含 `digitalSignature`，Extended Key Usage 只包含 `serverAuth`；
- serial 的值字节是 `credential_id` UUID 的 16 bytes；
- `not_before` 是签发时刻减 5 分钟，`not_after` 是部署配置的绝对 `gateway_not_after`；
- Local Origin CA 直接签发 leaf；grant 只携带完整 leaf DER。

Gateway Actual 的 leaf hash是 Caddy 实际加载的完整 leaf DER 的 SHA-256，不是 PEM、SPKI、chain、serial 或磁盘候选文件。

Server 签发使用 read–sign–compare-and-set：

1. 读取 current generation 与 CSR；
2. 事务外调用 Origin CA；
3. 短写事务重检 generation/CSR；
4. 写入 exact grant并commit；
5. 竞争失败时丢弃候选并重新读取。

CA、网络或文件 I/O 不能发生在 SQLite 写事务内。

### 9.2 Binding

Binding Component 同时管理 negotiated input 和 access target：

```text
BindingNegotiationIntent { negotiation_id, evaluation? }
BindingInput             { negotiation_id, submission_epoch, seat_code }
BindingAccessTarget      { bound? }
BindingAccessActualState { assignment_state, credential_state, context? }
```

规则：

- 比赛部署阶段，只有未绑定、唯一 contest 已就绪且 Home 为 `Steady`，并满足 §9.6 本地许可的 Device 在前台 waiting 中显示既有 Binding UI；普通等待画面仍为静态占位；
- Server 不发送 `OPEN_BINDING_PROMPT`；
- 每个 UNBOUND Device 恰有一个 current negotiation；
- 志愿者确认时 Client 先持久化新 `submission_epoch` 和 Seat，再发布完整 Input；
- 仅当本地 Binding 输入文件不存在时，Client 才按无记录处理。读取、解析或校验失败时，Client 报错并保留原文件，暂停分配新的 `submission_epoch` 和接受提交，直到能确定原记录的状态；
- 网络 replay 不推进 epoch；
- same epoch + same Seat 是 replay；
- same epoch + different Seat 是 protocol violation；
- 较旧 negotiation/epoch 不改变 current authority；
- Binding提交authority绑定当前Target plan；replacement在同一内存锁内先撤销旧plan eligibility，旧plan之后不能重新开放提交；
- 可修正业务拒绝写入 current negotiation 的 bounded evaluation，error code 只允许 `SEAT_NOT_FOUND`、`SEAT_UNMAPPED`、`SEAT_OCCUPIED`；
- 接受 Binding 时在一个组件事务内重检 Device 仍为 enabled 且 unbound、Seat、 Account mapping 和 Seat/Device occupancy，消费 negotiation、铸造新 `binding_id`并写 accepted association；
- Bound Target 在一次数据库一致性快照中取得 context、Account revision 和 vault ciphertext；数据库事务结束后才在受控内存中解密密码并进入当次完整 Target；
- Actual 只有 assignment 与 credential 都成功且 context coherent 时才携带 context；
- Actual 的 `FAILED` 或 context mismatch 只表示 drift，不自动修改 authoritative Binding；
- 显式 Unbind 删除 occupancy 并建立全新 negotiation；
- Import 不创建或删除 Binding。

#### 备用机与座位转移

管理员通过 `PUT /api/v2/devices/{device_id}/spare` 的 `reserved` 字段指定或移除备用机。只有启用且未绑定的设备可以指定。首次指定记录当前 Home 重置目标编号，重复指定保留原编号。指定本身不清理文件。备用期间 Server 忽略本机座位输入，移除指定时更新已有 negotiation，使之前的输入失效。备用标记与设备生命周期独立，既有全体启用设备操作仍包含已启用的备用机。

管理员和查看员通过 `GET /api/v2/spares` 读取备用机设备编号和当前候选状态。备用机须在指定后由管理员明确发起 Home 重置并确认完成。当前连接必须已上报有效状态，绑定凭据已清除，运行配置已生效，Waiting 位于前台且两个桌面均就绪。未绑定时网关应处于 Blocked，凭据编号和叶证书摘要须匹配目标。服务端在查询备用机列表和执行换机事务时都会校验关机目标。`shutdown_epoch` 和关机期限必须同时为空或同时为正数，否则查询或换机失败。关机请求有效期内不可换入。

管理员向 `POST /api/v2/devices/{device_id}/replacement` 提交原绑定编号 `previous_binding_id`、备用机编号 `spare_device_id` 及已现场隔离原机的确认 `original_isolated`。原机可离线，现场人员负责隔离仍可操作的旧会话。服务端在取得原机的 authority fence 前读取备用机的当前观测，避免两个方向相反的换机请求各自持锁等待对方的 DeviceActor。取得锁后，服务端在一个写事务中复核双方启用状态、原绑定、座位映射、备用资格、negotiation、Home 和 Session 目标以及关机期限。事务将原机禁用并解绑，为原机生成新的 negotiation，消费备用机标记和 negotiation，将原座位以新绑定编号分配给备用机并保存回执。提交后，服务端在原机的 authority fence 上标记禁用，释放锁后断开原机当前连接，通知新机读取目标。原机文件保留，新机继续显示 Waiting。操作不迁移本地文件。

同一原绑定编号只能成功转移一次。两台设备及原绑定编号相同的重试返回原 `replacement_binding_id` 和 `replayed=true`，冲突请求拒绝。回执确认数据库中发生过这次转移，当前桌面和凭据状态由最新连接观测确认。

### 9.3 Runtime Config

Runtime Config 当前只包含 canonical HTTPS DOMjudge origin：

- 唯一配置源是Server `config.toml` 的 `[runtime].domjudge_origin`，必须提供 canonical HTTPS origin；`bootstrap` 与首个管理员在同一事务中初始化 `runtime_config`，`serve` 启动时从部署配置同步；Operator Panel只在Device convergence中查看target/actual；
- 禁止 userinfo、path、query、fragment；
- Control Endpoint、trust root 和 Gateway hostname 永不进入远程配置；
- Client 不持久化密码到 Runtime Config；
- 应用新配置失败时 Gateway 数据面必须确认BLOCKED；BLOCKED也无法加载时Daemon失败退出，systemd硬终止仍可能持有旧READY配置的Caddy，并只从无listener的bootstrap配置重启；
- Target 重发必须幂等。

### 9.4 Session Control

Session Control 是 Device-level target，固定控制 seat0 的 waiting/contest 两个原生 GNOME/Wayland 会话，不存在 per-user target：

```text
SessionControlTarget
  foreground_target: waiting | contest
  terminate_epoch?
```

- `foreground_target` 是持续的前台选择 Level；waiting 表示“显示等待界面”，contest 表示“显示比赛桌面”。它选择固定会话角色，不表示 GNOME screensaver 的锁定状态；
- 新设备的默认目标为 waiting；绑定成功不改写该目标，由管理员选择 contest 后才显示比赛桌面。已有持久目标不因绑定、重连或重启重新初始化；
- 普通切换只调用受限 logind 激活能力，不调用 `LockSession`/`UnlockSession`，不结束任一会话，不改变 Home generation；两边比赛/等待进程继续运行；
- 固定 Unix 用户 waiting 和 teams 分别对应 waiting/contest 角色，Home 为 `/home/waiting` 和 `/home/teams`；角色 token 与用户名分开。两个用户各自拥有 GNOME compositor、用户总线和 Home，均由官方 GDM 创建和管理；每个角色最多一个合法会话，waiting 与 contest 各一个不构成 Ambiguous；
- 分开观测 contest 生命周期、两边精确 boot/session、桌面就绪、seat0 实际前台及 `waiting_ready`/`contest_ready`。健康 contest 生命周期统一为 `Running`；
- waiting 目标收敛需占位首帧已就绪且在前台；contest 目标收敛需当前 Home/Binding/epoch 条件满足、比赛桌面已就绪且在前台；
- 镜像对两个受管会话禁用自动锁屏及普通锁屏入口。意外出现的桌面锁屏属于显示异常，不能作为 waiting 目标已收敛的证据，也不通过“显示比赛桌面”自动绕过；
- 开机无有效 Target 或设备未绑定时显示 waiting；Home 健康后可通过固定 GDM API 预备 contest，再返回 waiting，不恢复旧 lease 的比赛放行。已经比赛中断网时保持现有会话，不因断网自动切换或重置；
- 重启后重新连接 Server，收到当前有效 Target 且 Binding、Home、会话就绪条件满足时，恢复 Server 保存的前台目标；不以重启前的物理前台覆盖远程目标；
- terminate 是仅作用于捕获的 contest 会话的单调 Transition；副作用前重检 boot/session，不得追逐 replacement。完成后正常收敛可经 GDM 重新准备 contest，不隐式 reset Home；
- Helper 串行执行激活、登录、terminate 与 Home mutation，共享固定排他边界。等待会话操作或 Home 恢复时，Helper 仍可响应只读查询。新 plan 的最终呈现必须晚于旧副作用重新观测，不能把 D-Bus 超时解释为已取消；
- `/var/lib/natsume/state`由tmpfiles在Daemon启动前固定创建；Daemon不在运行时重建丢失的状态根目录；
- Client 只在 durable completion 后推进 completed epoch。

`foreground_target` 只允许 waiting/contest；Actual 的 `foreground` 另可报告 greeter、other、none、unknown，不能把这些观测值作为远程目标。生命周期为 None/Starting/Running/Terminating/Ambiguous/Error。Wire 中缺失的前台默认为 unknown，缺失的 readiness 默认为 false；`contest_ready=true` 与非 Running 生命周期矛盾时拒绝整个报告。两项 readiness 都是当前控制 lease 的新鲜观测，不落入业务表。

Helper 的 `QueryManagedSessions` 分别返回 waiting/contest 的精确会话、生命周期、`desktop_ready`、`locked_hint` 和实际前台。Daemon 结合这些系统事实与 Agent 的当前展示确认生成 readiness：比赛需唯一 Running、精确身份、桌面已就绪且未锁屏；waiting 还需当前 Agent lease 对当前 UI revision 的首帧及实际全屏尺寸确认。`ConfirmSessionPresentation` 的参数携带 lease ID、boot/session、revision、首帧标记和宽高；总线调用者连接由 Device1 验证，不能由参数自报。

Helper 在一次完整观察中共用一份 logind 会话列表，并发检查两个角色的桌面。任一成功探针记录的前台与最终 seat0 前台不一致时，本轮两个桌面均不报告就绪。激活前复查精确会话；已在前台的目标跳过重复激活，仍需完成前台和桌面确认。

Agent 在注册前订阅 Device1 的 `SessionUiChanged(ui_revision)` 信号并监视服务所有者变化。Daemon 将版本号定向发送给当前租约内的 Agent。Agent 收到比本地更新的版本时调用 `GetSessionUiSnapshot`，忽略已被快照覆盖的通知，每 5 秒补查一次。服务所有者改变时撤销旧租约对应的本地输入并重新注册。每秒的窗口尺寸检查独立于快照更新。

Device1 的 Agent 鉴权使用 Helper 的 `ValidateWaitingSession` 实时核对 boot、唯一 Waiting 精确会话及 Running 生命周期，并保留恢复排空和 preparation 状态限制；该查询不执行桌面探针。每次调用仍验证总线调用者和适用的租约。绑定提交、维护、前台切换和周期安全观察继续使用完整桌面就绪检查。

Wayland 探针在角色自身 UID 下核对 GNOME SessionManager、compositor 的总线所有者与 PID/start time，并连接同一 compositor 的自有 Wayland socket。协议 roundtrip 必须返回有效输出；前台还检查 Mutter 电源状态和键盘/指针能力。Helper 比较探针前后的 logind 前台及 User.Display，矛盾或超时不报告就绪。

初始化及重建允许短暂取得前台；后台 compositor 可暂停绘制。普通切换激活已有精确会话，在既有有界时限内等待 Mutter 恢复输出与输入并重新核对前台事实，不重启或追逐替代会话。waiting 的激活资格使用健康 compositor 与活着的已鉴权 Agent，不依赖后台尚未产生的新帧；激活后仍须确认当前 UI revision 的全屏帧才允许 Home 维护或报告前台就绪。后台单纯缺帧不消耗 waiting 自动重建预算。

分辨率变化期间，Agent 可对当前 revision 提交首帧标记 false、宽高均为零的撤销报告，清除展示资格但保留已鉴权的 lease。显示器与窗口尺寸稳定且新帧完成后再确认；不通过重新注册恢复尺寸，不为健康静态页面开启持续重绘。

UI 选择推进 revision 后，旧帧不再证明 readiness，但替换帧尚未到达本身不撤回 Binding eligibility；观测仍因 waiting OS 条件、活着且认证的 Agent、前台、contest、Home 或当前 Target／epoch 事实失效而撤权。提交、维护和就绪仍要求精确当前 revision 的真实首帧；前台持续缺帧仍保留原有连续故障冷却与恢复预算。Agent 仅在收到现有 stale/incomplete-frame 拒绝、原帧身份／尺寸合法，且同一未过期 lease 上的新鉴权快照具有严格更新 revision 时刷新画面而不重新注册；拒绝的旧帧不被接受，新快照（含绑定后的队伍资料）仍等待实际新帧。错误身份、过期／替换 lease、未推进 revision、其他调用拒绝或失联继续 fail closed。本地 RPC 日志仅包含固定操作名与有界错误类别，不把异常 payload 放入诊断。

Helper 仅接受固定角色和捕获的精确身份。登录通过固定的 gdm 身份单次入口，调用 GDM/libgdm 的 greeter API：创建或复用 greeter，选择镜像的 Wayland session entry，以固定 `gdm-contest`/`gdm-waiting` PAM 服务开始验证并请求启动桌面。调用者退出不影响由 GDM 管理的桌面；不接受任意账户、session entry、PAM 名或 unit，不直接启动 Xorg/GNOME，不修改 GDM/GNOME 程序或资源。

开始认证前，固定 gdm 入口必须等待同一 seat0 Wayland greeter 的 GNOME 启动及 GDM 实际接收注册。Helper 的独立 system-bus observer 关联 RegisterSession 调用与成功回执，缓存仅对当前 boot、bus、GDM owner 和 greeter PID/start 有效；它不持有图形变更锁。观察任务在 2 秒内依次建立查询连接和监控连接并完成 `BecomeMonitor` 调用，超时后重试。固定 gdm UID 子进程核对 greeter 私有总线、SessionManager、原生 Wayland 输出/input 及精确前台，认证与启动前重复核对捕获身份。

固定 root unit 的准备时限为 40 秒。它先连接系统总线，再取得图形变更锁并重新核验对应角色的登录条件。建连、取锁和准备桌面共用前 35 秒，最后 5 秒用于在比赛登录失败时恢复 waiting。准备过程中记录各阶段，进程退出或结果未知时重读真实会话。GDM 继续拥有 worker、display 和桌面；缺失注册回执不授权终止不明 greeter，也不能凭 SessionManager Running 提前开始登录。失败保留明确阶段和错误，有条件时返回 waiting；调用者退出不代表已开始的 GDM 登录被取消。

Registration 的既有失败事件与 prepare 结果事件附带 `registration_stage`、`registration_kind`、`registration_elapsed_us` 和 `registration_stage_elapsed_us`。阶段与分类使用固定值，区分 probe 不可用或错误、proof 缺失、缓存不匹配、GDM owner 缺失、重复 proof、身份不匹配和 greeter 替换。计时从进入 Registration 开始，在成功离开、失败或超时时冻结，两条事件复用冻结值；未进入 Registration 的路径省略计时字段。新增字段只包含固定分类和数值，轮询不增加事件。

系统关闭顺序由镜像配置：logind 的 `session-*.scope` 通过 `Before=display-manager.service` 在停止时排到 GDM 之后，由 GDM 先结束自己的桌面与 worker，避免并行关闭中的 VT 等待。配置归属见[运行环境要求](client-environment.zh-CN.md#系统与桌面)，具体适配由镜像项目负责。

镜像还应通过 logind 的 `NAutoVTs=0` 禁止在普通空闲 VT 上自动启动 getty，并用 `ReserveVT=6` 保留独立管理员控制台，防止图形会话重建时与 agetty 争用终端。

Client 的账号、GDM/PAM、Kiosk、Wayland、Home 模板和登录隔离条件见[运行环境要求](client-environment.zh-CN.md)。

waiting 不可用时报告切换失败，必要时显示 greeter；不得以锁住 contest 冒充“显示等待界面”成功。故障修复只恢复 waiting，普通前台切换不触发重建。

### 9.5 Home

Home reset 使用单调 `reset_epoch`：

- same epoch 可重入；
- Client 通过 Prepare/Apply/Verify/Recover 完成；
- Helper与原生systemd主机的PID 1共享mount namespace，Home的挂载和验证都在该域内执行；unit显式设置`PrivateMounts=no`，同时保留`PrivateNetwork=yes`与`RestrictAddressFamilies=AF_UNIX`；
- systemd通过`OpenFile=/proc/1/ns/mnt:host-mount-namespace:read-only`预先打开固定宿主namespace，以唯一的fd 3交给Helper；Helper现有capability集合保持不变，无需`CAP_SYS_PTRACE`；该部署要求systemd支持`OpenFile`（253及以上）；
- Helper注册D-Bus服务前核验`LISTEN_PID/FDS/FDNAMES`，跟随`/proc/self/ns/mnt`与`/proc/self/fd/3`并比较namespace对象的device/inode；缺失交接、读取失败或不一致都拒绝启动，防止其他unit配置或drop-in引入私有挂载域后仍报告`Verified`；
- Helper 状态固定在 `/var/lib/natsume-privileged/home-reset`。写入前，Helper 逐级确认状态目录及其父目录均归 root 所有，且不允许组或其他用户写入。Daemon 不能重命名或替换其目录树。
- reset 是切到 waiting、关闭 contest 登录入口、结束旧 contest、清 Home、由 GDM 重建 contest 的完整流程；正常 reset 保持 waiting 的 session/GNOME compositor/Agent 及 GDM 实例不变，允许 greeter、闪屏及短暂前台变化；
- Helper 持有覆盖 Prepare/Apply/Verify/Recover 的 root-only 维护窗口。确认 waiting 可展示并激活后，先持久化 reset epoch、阶段和捕获的 contest boot/session，再撤销每次开机重建的 `/run/natsume-privileged/contest-permit` 许可；Prepare 负责结束捕获的比赛会话，不要求管理员另发 terminate；
- 采用发行版 pam_exec 调用固定 Helper 门禁子命令，覆盖允许的 contest 图形登录栈的 auth/account/open_session。门禁在共享短锁内确认许可并原子登记 GDM worker 的 boot/PID/start-time。Helper 先同步临时文件，重命名后再同步登记目录。扫描登记时，只有持有排他锁的 Helper 才能清理写入中断留下的私有 `<pid>.pending` 文件。正式登记保留到对应 worker 退出，不因 pam_exec 返回或 close_session 提前删除。
- Helper 关闭比赛登录许可、取消并排空登录事务，在同一文件排他锁内确认登记 worker、contest 会话、UID 进程、用户 manager 和 Home 占用均已消失。仅以 logind `GetUser` 返回的精确错误 `org.freedesktop.login1.NoSuchUser` 确认用户已最终退出并完成 `RemoveIPC`，其他 D-Bus 错误均保持比赛登录关闭；此后才允许普通卸载、清理或更换 Home。镜像设置 `UserStopDelaySec=0`，以满足现有 8 秒操作预算。取得 flock 后仍须核验上述条件；记录未知、损坏或操作超时时保持比赛登录关闭，禁止 force/lazy umount；
- 移除旧的全局 home-ready/GDM 启动互锁，不停止 display-manager。waiting/greeter 不受 contest 门禁阻塞；双方禁用其他登录入口及 linger。只操作固定角色，不开放任意 unit 控制；
- 当前 epoch 的宿主挂载和模板通过 Verify、完成进度 durable 后才允许 contest 登录；登录失败只重试桌面准备，不再次清空同一 generation。Home 完成与桌面/前台收敛独立上报，最终按最新 foreground_target 留在 waiting 或返回 contest；
- 开机 GDM 自动登录 waiting，Home 恢复独立执行；固定启动预备经同一 Helper 排他规则等待 Home 许可，再请求 GDM 创建 contest 并返回 waiting。Home 失败或 Helper 未就绪不阻止 waiting 启动；持久化 Verified 不能替代本次宿主挂载证据。健康 Helper 重启保留已有桌面与挂载，不恢复旧业务授权；
- 维护窗口显式版本化，只解析当前格式；格式损坏或未知时保持门禁关闭，不转换或删除记录绕过；
- Helper只向Daemon暴露该root-only目录是否包含状态；Startup在首次身份落盘前将其与Daemon-owned identity-bound artifact一并检查，任何残留都拒绝`CleanFirstStart`；
- `Prepared` marker只在generation目录链全部fsync后发布，same epoch重放必须重新验证完整generation；
- 当前 generation 的宿主挂载验证成功后，Helper 先将两行 `progress` 的阶段持久化为 `in_progress`，再登记单个后台删除任务。`HomeResetPhase::InProgress` 追加到既有 IPC 阶段编码；VerifyHomeReset 返回同 epoch 的启动或查询进度，不等待旧代次全部删除；
- 后台任务通过 `spawn_blocking` 执行既有 `remove_other_generations`（`std::fs::remove_dir_all`）并 fsync `generations/`。删除全程处于原维护窗口内，比赛准入关闭、teams UID 进程已排空，任务持有现有 MutationGuard 和 MaintenanceGuard。删除后重新核验当前宿主挂载、模板和同 epoch 的扩展清理记录，再持久化 `Verified`，按原顺序释放 admission 锁、结束窗口并发布 permit；
- Verify、RecoverHomeReset、RecoverLocalHome 和启动恢复共用一个任务槽；同 epoch 运行中只返回进度。Helper 重启或下一次调用发现持久待办时，在原 epoch 和捕获的 boot/session 下重新建立维护边界，继续删除剩余旧代次。RecoverLocalHome 在恢复持久进度前取得 mutation 锁、关闭比赛准入并核验清理策略；已运行的同 epoch 任务继续持有原维护边界。RPC 超时、Daemon 计划取消和控制连接断开不取消已接受的后台任务；删除失败保留进行中记录、维护窗口和剩余旧目录，供同 epoch 重试；
- 扩展清理的完成记录归 root 所有，文件名为 `cleanup-complete`，精确格式为 `2\n<reset_epoch>\n`。确认用户最终退出、临时文件及 FUSE 和 keyring 清理完成后，先持久化该记录，再发布 Home `Verified` 和登录许可。Prepare/Apply/Verify/Recover、启动恢复和 PAM 许可重放均要求同一 epoch 的当前版本清理记录。旧版仅验证 Home 的 `Verified` 或仅证明 CLEAR 成功的 v1 记录均不足以放行；升级时保留旧状态、关闭比赛登录，并显式提交新的 reset epoch 捕获、排空和清理旧会话。恢复流程不得捕获或终止未经授权的新会话；
- Daemon 对 Helper 的 `InProgress` 报告 Home `Resetting`，继续保留上一个 completed epoch 并维持访问关闭；仅在 Helper 报告 `HomeResetPhase::InProgress` 期间，按 500–1000 ms 抖动间隔轮询且不增长错误退避。Draining、Prepared、Applied 等其他阶段的重试沿用既有指数退避；实际 Home 控制错误继续报告 `RecoveryRequired` 并使用既有指数退避；已有唤醒提示仍可缩短当前等待。只有当前计划通过 Verify 确认 `Verified` 后才推进持久完成记录，周期观察不推进完成 epoch 或授予访问；
- reset 仅清理 contestant Home，以及 `/tmp`、`/var/tmp`、`/run/lock` 和存在且有效的 `/var/crash` 中已确认属于 teams UID 的对象。清理前，Helper 在上述各临时目录内准备同一文件系统上的 `.natsume-cleanup` 隔离目录，确认其归 root 所有、权限为 `0700` 且为空。待删除对象先移入隔离目录，再通过文件描述符复核设备号、inode 和属主，核验通过后才在隔离目录内删除。目录遍历基于已打开的目录描述符，使用 nofollow 和 `NO_XDEV`，不跟随符号链接，也不跨越任何子挂载（包括同设备 bind mount）；保留共享目录和其他用户拥有的对象。遍历前，按精确 `user_id` 和固定路径范围识别遗留的 teams FUSE，并以普通方式卸载；未知、层叠、忙碌或不受管挂载均导致清理失败。teams 目录内含其他用户拥有的对象，或待删除对象的上级目录可被其他用户修改或重命名时，保留相关对象并保持比赛登录关闭，等待维护处理；
- keyring 清理通过固定 `setpriv` 直接执行 Helper 的固定 `cleanup-keyrings` 子命令。子进程使用实际 teams UID/GID、空补充组、清空的环境、已移除的 inheritable/ambient capabilities 和 `NoNewPrivileges`，在新建的私有 session keyring 中调用安全 Rust API；长驻 Helper 的凭据保持不变，不使用 shell 或手写 unsafe。Helper 在阻塞线程中执行清理并同步等待子进程。等待失败或超过清理时限时，Helper 终止并回收子进程。D-Bus 请求超时后，清理任务继续持有图形变更锁和维护锁，直到子进程已回收且清理结束。凭据核验失败、操作被拒绝或超时均保持比赛登录关闭；
- keyring 清理用内核 Describe 逐一核验 `/proc/keys` 中密钥 serial 的实际属主并去重，再与 `/proc/key-users` 记录的该 UID 密钥总数比较，描述中的伪造换行或 UID 不参与属主判定。所有旧密钥和 keyring（包括仅被 keyring 限制规则引用的对象）均须失效（invalidate）；只有在原有时间预算内确认旧 serial 及描述已从内核中消失、该 UID 的密钥总数仅剩新建的 worker session，才允许发布完成记录。不延长预算等待默认 300 秒的垃圾回收。恶意移除 keyring WRITE/SETATTR/SEARCH 权限可能使清理无法完成，需要维护或重启；此时保持比赛登录关闭，不保证任意 ACL 下都能无重启恢复；
- 镜像必须先限制受管用户通过系统服务持久写入并处理旧状态，最后发布归 root 所有的 `/etc/natsume/contest-reset-policy`，内容精确为 `1\n`；文件及每级父目录均须归 root 所有，且不得是符号链接或允许非特权用户写入。该文件是静态镜像契约，与站点配置和首次启动状态独立；每次发布或使用登录许可时均重新核验，包括已有 permit。镜像拒绝受管 UID 修改 colord、NetworkManager 和 power-profile 的状态或配置，保留只读功能和管理员操作；停用并 mask 本地 CUPS 的所有激活入口，保留 DOMjudge HTTP 打印；限制 privileged FUSE/utempter helpers。journald 设置 `SplitMode=none`，维护时撤销旧 per-UID journal 的受管用户 ACL，保护 utmp/wtmp 历史，并保留管理员及共享日志；
- 当前版本清理记录对应的 epoch 已完成且宿主挂载仍有效时，同 epoch 重放或健康 Helper 重启仅重新核验，保留现有比赛桌面及完成后写入的 Home、临时文件和 keyring 数据。重启后若挂载丢失，只有确认不存在未捕获的比赛会话，才能在关闭比赛登录的维护窗口中恢复原 generation；已完成的清理范围不再清空；
- 不得删除 control key、Gateway material、Binding credential artifact 或系统配置；
- 损坏或无法验证时报告 recovery required 并 fail closed。

### 9.6 Session/Home 的访问关闭范围

Daemon 在现有 `SnapshotReconciler` 中从当前 Target 与新鲜 Actual 推导本地访问许可，不持久化另一份许可状态。唯一 contest 必须为 `Running` 且桌面已就绪，Home 必须为 `Steady`，`completed_terminate_epoch` 与 `completed_reset_epoch` 必须分别精确匹配当前目标（包括双方均无 epoch）；旧完成记录、超前记录和未知状态均不能放行。Binding 输入另要求前台 waiting、有效 Agent lease 和现有部署资格。

| Session/Home 状态 | 新Binding输入 | 经本机Caddy的上游访问 |
|---|---|---|
| 满足本地许可，且未绑定 | 前台 waiting 和 UI 资格均有效时允许 | 无Binding仍BLOCKED |
| 满足本地许可，且已绑定 | 不开放新绑定 | 同时满足Gateway/Binding/Runtime条件才READY |
| Home为Resetting、RecoveryRequired，或reset epoch未完成 | 禁止 | BLOCKED |
| Session为None、Starting、Terminating、Ambiguous、Error、未知，或terminate epoch未完成 | 禁止 | BLOCKED |

Daemon 应用 Caddy 配置并设置 Binding 输入资格后，再次观测 Session。若本地访问许可在此期间失效，Daemon 立即撤销 Binding 输入资格，确认 Caddy 已加载 BLOCKED 后再上报，并安排重试。撤销资格导致 UI revision 变化时，`waiting_ready` 置为 `false`，直到 Agent 确认新画面。

切到 waiting 本身允许保留上游访问，不撤销既有 Binding，不因前台切换必然重载 Caddy。关闭访问保留 Server 的 Binding 关系、身份及凭据，控制通信、状态上报和资源恢复仍可继续；观测错误沿用现有 lease 撤销、BLOCKED 确认和重连路径。Home 维护窗口的图形登录互锁仍由 Helper 独立持有。

新 reset/terminate 目标执行前，Daemon 先确认 Caddy 已加载 BLOCKED；reset 先激活 waiting，再执行旧 contest 清理、Home 恢复和 GDM 登录，最后按最新目标呈现。存在未完成 reset 时，旧 Session 收敛顺序不能提前返回 contest；维护后重新观测会话、Home 和前台，不能沿用旧事实。仅当前有效 Target 计划能恢复 READY 和 Binding 资格。周期观测只撤销访问，不授予访问；撤销资格不改变已排队的新 Target 的 plan 归属。发现异常或观测失败后先阻断，再上报或返回错误；无法确认 BLOCKED 则沿用 Daemon 失败退出、systemd 硬终止 Caddy 的处理。

GNOME 应用可运行在 `user@UID.service` 下的 scope，Agent 的 `GetSessionByPID` 不一定直接返回图形会话。Daemon 从总线取得调用者 PID/UID；直接查询成功时必须匹配精确 waiting，返回其他会话则拒绝。只有明确无所属会话时，才检查 `GetUserByPID` 为 waiting、系统 systemd `GetUnitByPID` 为该用户 manager，且 logind 的唯一用户会话与 `User.Display` 均指向声称的 waiting/seat0/Wayland。未知结果不降级，不信任自报环境变量。前后台不改变 lease 身份；waiting replacement 前必须排空旧用户 manager 和 UID 进程，旧 lease 随精确会话失效。

本地异常通过现有30秒观测周期发现，等待Server回应时继续观测。观测与资源副作用由单一调度器串行执行，阻断时延包含观测周期和当前操作已有的deadline。

## 10. Server 组件架构

### 10.1 组件分类

Server 业务采用纵向组件：

| 组件 | 是否由 `DeviceActor` 编排 | 主要职责 |
|---|---|---|
| Operator | 否 | 账户、会话、角色 |
| Contest/Import | 否 | Organization、Team、Seat、Account、mapping、vault import |
| Provisioning | 否 | 进程内Enrollment自动审批窗口；open自动审批，closed人工审批，重启即closed |
| Device | 否 | Device identity、control key、Enrollment review/activation、lifecycle |
| Gateway | 是 | Gateway intent/input/target/actual |
| Binding | 是 | negotiation、occupancy、access target/actual |
| Runtime Config | 是 | DOMjudge origin target/actual |
| Session Control | 是 | foreground/terminate target/actual |
| Home | 是 | reset target/actual |
| Power | 是 | power-off target/actual、shutdown epoch 与 deadline |
| TargetSubmission | 否 | receipt 去重及 Session/Home/Power 提交事务协调 |
| Print | 否 | DOMjudge 受理、就绪 FIFO、领取、有限尝试与恢复 |
| Photo | 否 | 来源授权、在线／离线成果接收、当前成品和候选 |

Active资源由`DeviceActor`按固定wire结构显式编排；各component只接收自身transition实际消费的Input或Actual，不用统一trait 制造`()`、空Intent或未使用参数。Device、Provisioning、Operator和Import保持独立 concrete component。`device_control/admission.rs` 只负责连接期的 Challenge/Proof 分类与 Enrollment Ready barrier，不是业务 authority owner。 其中间类型是admission module私有实现细节； `device_control::serve_connection`使用Device Component的公开事实完成单向编排， 不把protocol状态移入Device Component。

### 10.2 Active component contract

production `DeviceActor`是当前唯一编排消费者，而六个资源的Input、Actual、Intent、 Target和错误均不同，因此不建立`StateComponent` trait或泛型runner。Actor直接调用 concrete component method；固定顺序和完整wire字段在调用点可见。

资源transition必须：

1. 只消费当前lease已经整体校验通过的fresh Input/Actual；
2. 只把fresh Actual传给确实据此运行Intent Policy的component；
3. 只把fresh Input传给确实据此运行transition的component；
4. 只把恢复必需的accepted input与authority写入组件事务，不保存原始projection；
5. 保持exact replay幂等。

资源materialize必须：

1. 从自己的数据库视图读取ServerIntent与已接受的必要Input事实；
2. 调用组件内部纯`resolve(intent, accepted_input)`；
3. 只返回 committed stable target；
4. 不读取 Actual 作为 current Resolve 参数。

Session、Home、Power及无需签发／轮换的Gateway在稳态materialize中使用只读事务。Home缺行等价于无reset epoch，Power缺行等价于无shutdown epoch／deadline，默认读取不创建行，实际mutation才创建。Session的缺行在HTTP与convergence中表示尚未初始化，首次materialize仍以幂等写提交Waiting／无terminate epoch；Gateway generation ID同样必须先提交再发送。两者先读，只有缺行才申请写事务，Gateway签发及过期轮换保持既有提交顺序。

组件可以在内部执行有限的 transition→re-read→resolve，但不建立通用 fixed-point engine。每个组件明确证明自己的 transition 会终止。

### 10.3 Active 资源的静态编排

WP4-WP6实现concrete Active components；WP7的production `DeviceActor`通过 `DeviceControl`的显式组件依赖按固定wire structure调用它们，不增加 `StateComponents` wrapper。

不使用：

- `Vec<Box<dyn ResourceComponent>>`式动态集合；
- 字符串 component ID；
- `Any`/downcast；
- 宏生成的异构执行器；
- feature-controlled server/client 双面组件。

顶层显式调用每个组件。

### 10.4 Feature 组装

`feature::load(database, &config, utc_offset)` 加载进程资源并组装各 feature，返回 `LoadedServer`。`serve` 解构这个结果，将窄认证句柄、Journal emitter、Lifecycle 和已绑定状态的路由交给 `http::mount`，将 Print 句柄交给后台任务入口，将运行期资源交给 `ServerRuntime::serve_until`。

```rust
pub(crate) struct LoadedServer {
    pub(crate) runtime: ServerRuntime,
    pub(crate) routes: AccessRoutes,
    pub(crate) operator: Arc<OperatorComponent>,
    pub(crate) print: Arc<PrintComponent>,
    pub(crate) journal: Journal,
    pub(crate) lifecycle: ServerLifecycle,
}

pub(crate) struct ServerRuntime {
    lifecycle: ServerLifecycle,
    device_control: Arc<DeviceControl>,
    journal: JournalComponent,
}
```

`LoadedServer` 的字段供 transport 挂载和运行期启动使用。各业务 handler 只取得已绑定在路由上的窄状态；WSS 连接处理和 Actor 使用显式传入的 `Arc<DeviceControl>`。`ServerRuntime` 持有同一 Lifecycle、同一 DeviceControl 和唯一 Journal writer，按 §11.1 关闭。

组合层的 `Infra` 持有 `Database`、`Arc<VaultSession>`、Journal emitter 和 `ServerLifecycle`。私有的 `LoadedResources { infra, journal, gateway }` 表示已加载资源，仅传入 `assemble` 并立即解构。Print、Contest 和 Photo feature 以借用参数传入；`assemble` 依次构造 Operator、Provisioning、Device、Import 和 Journal feature，通过具名参数传递跨 feature 的共享句柄，并合并路由。每个组件只构造一次。

| Feature | 组装和 HTTP 状态 |
| --- | --- |
| Journal | 从唯一 writer 取得 reader，与共享 Operator、DeviceControl 的 `LiveLeaseView`、启动时区偏移一起构造 `JournalQuery`；handler 提取 `State<JournalQuery>` |
| Print | 加载文档存储并构造唯一 `Arc<PrintComponent>`，绑定 public、operator、source、client 四组路由；配对限流、认证与后台到期任务共享该实例 |
| Operator | 构造唯一 `Arc<OperatorComponent>`，绑定账号管理和登录 session 路由，并供认证及 JournalQuery 使用 |
| Provisioning | 构造唯一 `Arc<ProvisioningComponent>`，绑定 operator 路由，并将同一 Arc 传给 DeviceControl |
| Contest | 构造唯一 `Arc<ContestComponent>`，绑定 public、operator 路由，并将同一 Arc 传给 Photo 和 Import |
| Photo | 加载初始化与成果存储，构造持有共享 Contest 和 ServerLifecycle 的唯一 Arc<PhotoComponent>，所有 Photo 路由绑定该实例 |
| Device | 构造 Device、Binding、SessionControl、Home、Power、RuntimeConfig、DeviceControl 和 TargetSubmission，接收已加载的 Gateway 与共享 Provisioning |
| Import | 构造唯一 `Arc<ImportComponent>`，接收共享 Contest 和 DeviceControl；上传与提交路由绑定 `ImportState { import, device_control }`，候选组织及 logo 路由绑定 `ImportCandidateState { import, contest }` |

Device 的 Home、SessionControl、Convergence 和 WSS 路由直接绑定对应组件或协调器的 Arc；lifecycle 与 enrollment 共用 `DeviceRecordState { device, device_control }`，Binding 使用 `DeviceBindingState { binding, device_control }`，TargetSubmission 使用 `TargetSubmissionState { target_submission, device_control }`。Import 提交成功后，handler 仍调用同一 DeviceControl 的 `publish(change)`。

`AccessRoutes` 保存 public、operator、source 和 client 四组已绑定状态的路由。`http::mount` 固定注册无状态的 `GET /api/v2/health`，对受保护分组的每条 MethodRouter 挂载认证，并保持外层 HEAD 拒绝、审计和 completion 的顺序。克隆路由只克隆已绑定的共享状态，预算、缓存和 DeviceRegistry 仍由同一实例持有。

测试资源准备位于 `feature::tests::ServerFixture`。它替换 Vault、Gateway、存储目录和 Journal channel 的准备方式，借用已构造的 Print、Contest、Photo，随后调用同一个 `assemble`。函数末尾的 `finish(LoadedServer, ImportFeature, JournalFeature)` 回调在生产端返回 LoadedServer，在测试端将内部创建的 Import、Journal feature 接入具名 `TestServer`。测试通过 runtime 的测试访问器取得协调器，直接使用与路由相同的 Import 工作预算和 Journal 查询状态。测试结构和访问器仅在测试构建中编译。

`DeviceControl` 通过 `DeviceControlDependencies` 显式接收 Device、Provisioning、Gateway、Binding、Runtime Config、Session、Home、Power、Journal emitter 和 Lifecycle，私有持有 DeviceRegistry、Enrollment 审批串行门及 fencing/eviction 操作。HTTP 与协调器共享 Provisioning、Device、Binding、Session、Home 的 Arc；Gateway、Runtime Config 和 Power 由协调器消费。单组件操作由 handler 直接调用，跨组件用例和需要 Registry、fence、actor 的操作由 DeviceControl 编排，详见 §10.6。

`feature::load` 保持资源加载的失败顺序，启动错误由 `StartupError` 保留 source，统一通过 `CommandFailure::Startup` 包装一次。完整 ServerConfig 只由组合入口读取；feature 和组件通过具体参数取得依赖。后台入口 `background::start_background_tasks(&PrintComponent)` 返回持有取消信号和任务集合的 `BackgroundTasks`，由 runtime 负责关闭。目前仅启动 Print 到期检查，具体初始化等待和错误映射由组合层显式编写。

设备应用用例集中在`device_control/application.rs`的`impl DeviceControl`分片，准入和关闭原语位于`device_control.rs`。当前共有十二个有实际消费者的用例／运行时入口，不计构造函数和私有实现方法：

- `read_device_status`、`read_device_statuses`汇总组件当前事实和lease observation；HTTP convergence端点从单Device结果中提取convergence，不另建查询转发方法。
- `active_device_ids`读取Registry的在线集合，供TargetSubmission入口显式构造在线设备scope。
- `disable_device`、`revoke_device`、`approve_enrollment`、`automatically_approve_enrollment`编排authority提交与fencing/eviction；它们通过`Admission`派生进程持有的任务，只克隆协调器。自动审批和人工审批共用提交、fence和eviction顺序。
- `publish(TargetChange)`消费组件返回的影响范围，向已有Actor发出提交后通知，不创建Actor。
- `attach_device_lease`负责attach前后exact authority重检与lease替换；只在Device Control模块内向WSS处理返回既有lease ID和handle，不接管socket。
- `try_reserve_handshake`在upgrade前检查生命周期准入并预留短期认证容量；`reject_admission`记录带封闭stage的运行时拒绝事实。
- `shutdown`关闭Registry并等待所有actor确认结束lease，包括等待首个Actual的lease。

单资源mutation仍直接调用owning component：Binding解绑调用 `DeviceBindingState.binding.unbind`，Device启用和review否决调用 `DeviceRecordState.device`，Target提交调用 `TargetSubmissionState.target_submission.submit`；有`TargetChange`时，成功后交给`publish`。这些操作不经协调器的一对一包装。组件在自己提交后发出对应事实，入口显式传入`JournalContext`，详见§10.6。协调器方法不接受父容器；Registry操作与锁不再向组合对象暴露。 Attach携带的`Weak<DeviceControl>`属于lease运行上下文，Actor按事件临时upgrade， 不建立协调器、Registry与Actor之间的长期强引用环。

### 10.5 组件内部数据库

每个组件持有自己需要的 concrete dependency：

```rust
pub(crate) struct GatewayComponent {
    database: Database,
    issuer: Arc<GatewayIssuer>,
}

pub(crate) struct BindingComponent {
    database: Database,
    vault: Arc<VaultSession>,
    journal: Journal,
}
```

规则：

- HTTP、WSS 和 DeviceActor 不直接写业务表；
- 组件公开业务方法，内部 DB adapter 私有；
- 一张业务表只有一个 mutation owner；
- 组件可以通过明确 read model 读取其他组件的公开事实，但不得修改其表；
- 必须在同一组件事务内原子变化的表由该组件组合；
- 数据库 row、Diesel 类型和 store error 不泄漏出组件；
- 不创建 Repository、UnitOfWork 或 DI framework trait。

TargetSubmission 是明确的事务协调用例：它拥有 receipt 表和整个短写事务，在同一事务中 通过 Device 的公开事务读方法确定资格，再调用 Session/Home/Power 的同步事务业务入口。 Session/Home/Power 仍独占各自表的校验与写入规则，DB adapter 不公开；HTTP 和 TargetSubmission 不直接写这三类目标表。每设备可继续的领域拒绝必须发生在该设备第一次写入前， 写入/行数不符/receipt 保存/commit 失败必须回滚整个提交，不引入通用跨组件事务框架。

### 10.6 分层、调用路径与事件归属

Server按调用职责分成四层，依赖只向下：

```text
入口层：HTTP handlers / WSS serve_connection / BackgroundTasks
  ├─ 单组件操作 ─────────────────────────→ 组件层
  └─ 设备编排／日志查询 → 协调层：DeviceControl / JournalQuery
                              ↓
                         组件层：各owning component
                              ↓
基础设施层：Database / Journal emit句柄 / ServerLifecycle / Vault
```

`feature::load` 在组合层构造依赖图，将已绑定窄状态的路由和运行期资源交给入口。业务 HTTP handler 从各 feature 的窄状态取得具体组件或协调器；WSS 处理取得显式传入的 `Arc<DeviceControl>`，后台任务只保留自身需要的依赖。组件和协调器按构造参数使用依赖。

协调层按具体用例划分：`DeviceControl`负责设备mutation与运行时编排，`JournalQuery`负责只读日志查询、时间线重建、概要、导出和状态。`JournalQuery`只持有`JournalComponent::reader()`、共享`Arc<OperatorComponent>`和构造时注入的`LiveLeaseView`；该view只弱引用Registry目录、读取actor维护的当前session cell，不持有整个DeviceControl、不发送actor消息、不延长协调器或actor生命周期。另一协调器所需的运行时事实必须通过这种窄只读视图注入，不能互持协调器句柄。Operator通过自己的只读DB方法批量解析当前显示名；失败时保留ID，显示名未知。handler只解析／校验输入、检查权限、调用注入的`JournalQuery`并序列化，不实现重建或跨组件业务规则。

PhotoFeature 只构造和绑定唯一 Arc<PhotoComponent>。PhotoComponent 持有共享 Arc<ContestComponent>，在自身数据库事务中读取 Contest 公开名单事实，独占初始化、成果接收、查询和导出的业务规则、事务与存储。图片读取、解码和 ZIP 生成在事务外执行，不另建 Photo 根目录协调器。

1. **依赖只向下。** 组件不持有协调器或Registry；除明确的业务只读依赖外不持有其他组件实例，不为日志发出互调组件。Photo 对共享 Contest 的单向只读依赖用于名单、校徽和同事务名单校验，Contest 不反向依赖 Photo。TargetSubmission既有的同步事务业务入口继续遵循§10.5，不扩展成组件实例间的隐式调用。协调器依赖具体组件和基础设施，不能依赖入口或父容器；协调器之间也不互相依赖。
2. **调用路径由实际用例决定。** 单组件操作由入口直调组件；设备mutation只有跨组件编排或需要Registry、fence、actor等运行时状态时才走`DeviceControl`；日志查询由`JournalQuery`协调只读依赖。协调器不增加一对一转发方法；组件返回的`TargetChange`仍由调用方交给`publish`，组件不反向通知Registry。
3. **谁提交，谁在提交后发事件。** Binding拥有`BindingBound`／`BindingRejected`／`BindingUnbound`，Device拥有`LifecycleChanged`、`ReviewCreated`／`ReviewCancelled`／`EnrollmentDenied`／`EnrollmentApproved`，TargetSubmission拥有逐设备`TargetSubmitted`（包括receipt replay）；Operator拥有`AuthSucceeded`／`AuthFailed`、`LoggedOut`、`PasswordChanged`、`PasswordResetIssued`／`PasswordResetCompleted`和`InvitationRegistered`。事件只在事务提交、进程内review转换成功或认证决策完成后发出；Changed-only、winning-only、no-op静默和提交快照规则由owning component维护。协调器及其actor、连接处理拥有lease、`Disconnected`、`ActorStopped`、`ReconcileRetry`、`ActualChanged`、`AdmissionRejected`、`ActivationCommitted`和`AdmissionCompleted`等运行时事实。入口层只负责请求级事实，`OperatorRequest`由审计入口发出，不重复发出领域事件。
4. **发起者上下文显式传参。** HTTP审计入口创建共享typed `RequestAudit`，认证层写入已验证的`OperatorIdentity`，handler补充operation/result ID；入口在request span内一次捕获有效OpenTelemetry trace ID，并从这些事实构造包含request ID、trace ID和已知actor的`JournalContext`，显式传给组件或协调器；WSS显式传peer IP和当前已知事实。不在组件或协调器内部从request extensions隐式读取身份。actor只携带device/session上下文；操作人身份只通过显式的`FenceReason`／Evict上下文传入。

`Journal`像`Database`一样在构造时注入确实发事件的组件：当前为Binding、Device、TargetSubmission和Operator。`JournalComponent`由组合入口构造并持有writer生命周期，组件只持有可廉价克隆的emit句柄，不打开日志库、不启动writer，也不负责关闭。日志投递仍是有界、同步、无I/O的best effort操作，不参与业务提交或控制决策。

## 11. Server runtime 与 Actor

### 11.1 Composition root

当前 Server 启动顺序是：

```text
main：bootstrap_logging → 单线程捕获UtcOffset（失败只告警一次并退回UTC）
  → Tokio runtime
Database + ServerConfig + startup UtcOffset
  → feature::load
      → VaultSession
      → GatewayComponent { Origin CA }
      → PrintFeature { Arc<PrintComponent> { document storage } }
      → ContestFeature { Arc<ContestComponent> }
      → PhotoFeature { Arc<PhotoComponent> { initialization/results storage, shared Arc<ContestComponent>, lifecycle } }
      → ServerLifecycle { admission + TaskTracker + shutdown signal }
      → JournalComponent::start { writer + ServerStarted }
      → Infra { Database + Arc<VaultSession> + Journal emit + lifecycle }
      → assemble { LoadedResources, borrowed Print / Contest / Photo, startup UtcOffset }
          → OperatorFeature + ProvisioningFeature { Database / Journal }
          → DeviceFeature { shared components + Arc<DeviceControl> { concrete dependencies, DeviceRegistry, Journal, lifecycle } }
          → ImportFeature { Arc<ImportComponent> { Database / Vault }, shared Arc<ContestComponent>, shared Arc<DeviceControl> }
          → JournalFeature { JournalQuery { journal reader, Arc<OperatorComponent>, LiveLeaseView, startup UtcOffset } }
  → LoadedServer
      → operator / print { shared authentication handles }
      → journal { emitter } + lifecycle { shared admission }
      → ServerRuntime { shared lifecycle + Arc<DeviceControl> + JournalComponent writer }
      → AccessRoutes { Journal routes bound to JournalQuery + Print / Operator / Provisioning / Contest routes bound to their shared Arc + Photo routes bound to shared Arc<PhotoComponent> + Device / Import routes bound to per-handler narrow states }
  → bootstrap 确认与部署 RuntimeConfig 应用
  → TLS listener
  → background::start_background_tasks(&PrintComponent) { Print attempt expiry }
      → BackgroundTasks { cancellation + JoinSet }
  → http::mount { feature routes + fixed health + narrow authentication + audit + completion }
  → ServerRuntime::serve_until { TLS listener + HTTP router + BackgroundTasks + shutdown signal }
      → HTTP serving task { AbortOnDropHandle }
          → Device WSS { Arc<DeviceControl> }
```

Journal HTTP handler直接持有JournalQuery，Print、Operator（含登录 session）、Provisioning 和 Contest HTTP handler直接持有各自组件的共享Arc，Photo HTTP handler直接持有同一共享 Arc<PhotoComponent>，Device HTTP handler直接提取各自的窄状态，Import HTTP handler 提取 `ImportState`，两个候选组织接口提取 `ImportCandidateState`；WSS和DeviceActor使用其中构造的同一DeviceControl。JournalQuery只读，不新增后台任务或关闭步骤。`GatewayIssuer`由Gateway Component持有。不存在全局singleton，也不允许transport重新组装组件依赖。`serve`负责连接／迁移业务数据库、加载 `LoadedServer`、绑定TLS listener、启动后台工作、组装HTTP路由并提供关闭信号，再调用 `ServerRuntime::serve_until` 运行HTTP；组件不自行重复加载共享依赖，各 feature 通过具体参数取得配置值。日志库打开失败进入degraded并由writer重试，不使业务Server启动失败。

`ServerRuntime::serve_until`在收到关闭信号或HTTP服务结束后，按以下顺序关闭：

```text
runtime.lifecycle.begin_shutdown()
  → http_stop.cancel()，通知HTTP服务进入graceful shutdown，停止新HTTP
  → lifecycle.wait()，最多10秒，超时记journal计数和tracing
  → DeviceControl::shutdown()，结束全部registry lease并等待actor确认
  → BackgroundTasks::shutdown()
  → runtime.journal.shutdown()，ServerStopping → closed → drain/flush → join writer
  → 等待HTTP serving task结束并汇总结果
```

`begin_shutdown`一次性关闭准入并取消在途WSS握手，待人工审批的Enrollment也释放`Admission`；新mutation返回503 `server_stopping`。已获准的HTTP mutation及其派生任务由同一`ServerLifecycle`跟踪，等待完成业务提交和publish后才关闭actor与journal。准入凭证覆盖attach后的SessionReady最终发送及AdmissionCompleted／AdmissionRejected收尾，并响应关闭信号；进入run_active前释放，不覆盖长连接，其lease由下一步Registry关闭终止；不能先等待全部WSS自然结束再关闭Registry。Registry在自身锁内关闭并取出handle，锁外发送actor关闭事件、等待确认并join全部supervisor（包括已退休actor），确保其终止事件先于journal关闭，继续保持fence→registry锁序及identity re-check协议。

HTTP serving task 由 `AbortOnDropHandle` 持有，运行或关闭 future 被释放时请求中止；正常路径在关闭 Journal 后等待并汇总其结果。HTTP优雅关闭期间后台检查继续运行，直到显式关闭`BackgroundTasks`。不论HTTP成功还是返回错误，均完成生产者、actor、后台任务和journal的关闭；HTTP与后台关闭同时失败时保留HTTP原错误，后台错误另有结构化日志。运行期错误由 Snafu 类型 `RuntimeError` 的 `Http`、`ServingTask`、`Background` 变体保留 source，`CommandFailure::Runtime` 包装该错误并沿用原有顶层文案。Journal flush使用`[journal].flush_timeout_seconds`（默认10秒），超时计数、日志及best effort终止标记由 `ServerRuntime` 持有的 `JournalComponent` 负责。

命令不直接调用Print维护方法，也不为组件增加各自的定时器或`select!`分支。后续实际需要的后台工作在组合入口增加明确的启动调用、必要的初始化等待和具名业务错误映射，任务交给同一个集合持有，不增加专用句柄字段或重复关闭流程，也不引入通用任务注册表、任务trait或后台任务管理框架。

`BackgroundTasks` 使用现有 `tokio-util` 的 `DropGuard` 和 Tokio 的 `JoinSet<Result<(), BackgroundError>>` 管理取消及异常释放。正常关闭先统一取消，再持续等待直到任务集合排空；业务错误、panic 或任务取消均记录日志，不因单个任务失败而提前结束等待，最终返回首先收到的错误并保留其源错误。panic 日志只记录状态，不记录 panic 内容。服务运行或关闭过程被取消时，所有者释放会取消并请求中止所有剩余异步任务，不把任务遗留为独立循环。释放不能异步等待，也不能强行终止已经提交给共享数据库执行器的阻塞事务，这些事务仍按原有边界完成或回滚。Print 后台任务持有数据库依赖和共享的到期 inbox；任务继承启动处的 tracing 订阅器和当前 span。

Production WSS handler只把socket交给`device_control::serve_connection`。该入口在模块 内完成admission与Enrollment握手，通过`DeviceControl::attach_device_lease`完成最终复查和Registry attach； handler不传递或match admission中间状态。

匿名入口采用固定容量与快速拒绝：

- TLS listener最多保留2048条已接受连接，TCP连接许可随底层IO存活，覆盖TLS、HTTP keep-alive与WebSocket upgrade，直到socket关闭；打包Server的`LimitNOFILE=4096`保持不变，其余FD供数据库、校徽文件和日志等使用；
- TLS在途握手最多64个，保持5秒deadline；容量不足时关闭新连接，不创建等待任务。已完成握手优先交付，失败与超时释放连接容量；
- DeviceControl在HTTP upgrade前预留最多64个短期认证名额，满额返回503与`Retry-After: 1`；失败、断线或SessionReady后释放，active lease不占用短期名额；
- Enrollment review registry在创建时原子检查640条上限；新review成功登记后释放短期认证名额，长期人工审核由registry条目约束，删除或认领即释放名额。exact committed replay和Resume不占用待审核容量；
- 各容量由既有owner维护，不建立统一admission manager；上限限制资源积累，不承诺同一匿名网络入口在持续饱和时仍能保证新连接公平性。现场验收须测量RSS、FD、拒绝行为及已有控制连接延迟。

HTTP 入口使用 Hyper 的 HTTP/1 builder、`TokioTimer` 和 `header_read_timeout`，等待首个或后续完整请求头的期限固定为30秒；收到部分请求头不重置期限。后续计时从上一请求正文读取和响应发送均完成、开始等待下一请求头时启动，因此空闲 keep-alive 会在下一次60秒 Logo 轮询前关闭并释放连接许可。该期限不覆盖请求正文读取、handler 执行、响应正文发送或已升级的 WebSocket。HTTP 服务循环继续通过 Axum 的 `ConnectInfo<PeerAddress>` 提供 socket 对端地址；关闭时先释放 Listener 和未完成的 TLS 握手，再通知 HTTP 连接优雅关闭并等待在途请求及响应排空。WebSocket 的关闭由现有 DeviceControl 生命周期管理。

### 11.2 Registry

`DeviceRegistry` 是小型内存 map：

```rust
HashMap<DeviceId, DeviceHandle>
```

Registry：

- 启动为空；
- `DeviceControl::attach_device_lease`完成exact authority/lifecycle预检查后按`device_id`懒创建Actor， 替换lease后再次复查；authority mutation也只为已存在的Device取得或创建Actor；
- 锁只保护 map，不跨 `.await`、DB 或 channel send；
- 不按 HWID 创建 MachineActor；
- 不维护 public-key/HWID alias authority；
- 不扫描数据库预热全部 Device；
- 健康Actor可保持到进程结束；supervisor以Weak引用Registry，异常退出时只移除mailbox仍属于同一Actor实例的entry，迟到清理不能删除替代实例；
- `get_or_spawn`发现mailbox已关闭时只warn一次并替换entry。清理和替换都先等待旧authority fence，避免在disable／revoke提交完成前暴露新的未fenced实例；新attach仍在lease替换前后复查数据库authority。

HWID 并发和一个 non-revoked Device 约束由数据库 unique constraint 最终仲裁。

### 11.3 DeviceActor

每个 Device 恰有一个单消费者 Actor：

```rust
enum DeviceEvent {
    ReplaceCurrentLease { control: Weak<DeviceControl>, outbound, replaced },
    ReconcileClientState { session_id, snapshot, received_at_unix_ms },
    EvictCurrentLease { evicted },
    ReadConnectionState { respond },
    ClearLeaseIfCurrent { session_id },
}
```

Actor任务的JoinHandle由独立supervisor等待。非正常结束记录一次error，包含device_id与panicked分类，不记录panic payload；Registry及全部handle释放导致mailbox／Dirty关闭时正常退出，不作为故障。supervisor不持有强mailbox sender或强Registry引用，保留现有关闭语义。

Actor 只拥有临时协调状态：

- current lease；
- 首个有效 ClientState 到达前不生成target；
- 有界 mailbox；
- 独立于mailbox容量、可合并的Dirty watch；
- attach时保存在current lease中的`Weak<DeviceControl>`，处理事件时临时upgrade， 不在Actor内长期持有强引用，也不在ClientState事件中反复传递状态；
- 首个有效ClientState之后才可使用的低频完整Target刷新计时器；
- current outbound sender；
- current lease的latest fully-validated typed Actual与receive-time。

Actor 不拥有：

- 业务 truth cache；
- Command queue；
- 资源独立 channel；
- 持久化 mailbox；
- 数据库 transaction；
- Machine lifecycle aliases。

### 11.4 ClientState 主流程

```text
validate current lease
  → validate complete snapshot
  → construct typed Actual observation
  → Gateway ingest
  → Binding ingest
  → Gateway materialize
  → Binding materialize
  → Runtime materialize
  → Session materialize
  → Home materialize
  → encode complete ServerStateSnapshot
  → send on current lease
  → retain typed Actual observation
```

Actor按失败所属步骤与typed source分类：不完整／非法snapshot、Gateway ingest的非法或冲突CSR、Binding ingest的冲突submission属于Client fault，以`info`报告后终止lease；其他非瞬态Server fault（包括损坏持久化数据、Vault／签发失败、epoch耗尽和Device不存在）以`error`报告后终止lease。

连接池不可用、数据库工作预算耗尽，以及Diesel明确报告的SQLite BUSY／LOCKED属于Server transient fault。Actor以`warn`记录device ID、连续失败次数和完整错误链，保留当前lease，复用refresh计时器在5秒后重试。ClientState失败时仅保留最新一份完整pending snapshot及其原始receive-time；同一lease的新ClientState立即替换pending并照常处理。重试tick优先重新reconcile pending，否则重新materialize完整Target。两条路径共用每lease连续失败计数，成功清除pending并归零；连续第3次瞬态失败以`error`报告并终止lease。被fence的lease立即终止，不能进入重试。

Session／Gateway的初始化完成后，Session、Home、Power和无需签发／轮换的Gateway materialize不再空开IMMEDIATE。Gateway／Binding ingest及Binding materialize仍保留既有写边界，完整ClientState reconcile并非只读。

初期顺序执行。SQLite 是单写者，提前并行只会增加 cancellation、错误聚合和 race。只有测量证明瓶颈后才考虑并行 materialize。

跨组件读取不要求同一数据库 snapshot。组件必须语义独立；Operator mutation在commit后 推进Actor独立的Dirty watch，重复通知可以合并；若发生在materialize期间，watch仍会触发下一份 完整`ServerStateSnapshot`。若发现两个资源必须在同一时点原子一致，应合并为一个组件。

### 11.5 Dirty、Evict 与周期收敛

会改变Active resource target的Server mutation接入时：

1. owning component提交业务后返回带`#[must_use]`的`TargetChange`，声明单Device、Device集合或全部已连接Device；
2. 调用方将该值交给`DeviceControl::publish`，推进对应Actor的可合并`Dirty` watch；
3. `/api/v2`中除GET、HEAD、OPTIONS之外的请求由进程持有的任务完成认证、业务提交与publish；请求取消不再截断提交后通知，任务保留当前request span与tracing dispatcher。

组件不能反向持有 Registry。Binding解绑、Operator Target提交（含receipt重放）和Import commit均返回`TargetChange`。Gateway／Binding的ingest及各资源materialize位于Actor自身的完整状态收敛流程，直接发送本轮结果；Runtime部署配置只在启动、接入连接前提交。

Dirty不携带业务数据，也不占用业务mailbox；Actor在首个有效ClientState后另以固定低频周期从数据库重新生成并发送完整Target，作为独立反熵路径。各lease使用现有随机session ID将首次刷新分散到一分钟内，避免批量上线的Actor同相读取数据库。Client对与current/queued Target完全相同的周期帧直接合并；idle时仅在它刚发布了变化的Actual、正在等待Server回应时，才用相同Target重新执行收敛。当前规模允许Import/Runtime全局变化后直接dirty all connected actors。

Device disable、revoke和current control-key replacement不是普通target变更。它们在 Device Component commit后对准确`device_id`发送`Evict`，终止current lease； `Evict`不能合并为或降级为best-effort `Dirty`。组件仍不反向持有Registry， 该用例顺序和runtime原语都封装在`DeviceControl`内，组合对象不参与执行。 为保证authority commit后旧lease零写入，协调器先取得该Device的authority fence， 与正在执行的ClientState/Dirty互斥，再调用Device Component提交authority mutation， 在释放互斥前标记lease fenced，随后发送并等待`Evict`确认；组件提交失败时不fence。 Lifecycle入口在创建Actor前先确认Device存在，不存在的合法ID不能留下Registry entry。 该mutation→fence→evict序列由进程持有的任务完成，不因发起它的HTTP请求取消而中断。 审批另持有`DeviceControl`的串行门，在读取当前authority后取得其fence； 完成旧lease eviction后才交付activation通知。自动审批复用同一用例；Provisioning组件通知窗口状态变化，Device Component仍拥有review claim和数据库事务。

### 11.6 Channel 与背压

- Actor mailbox 和每 lease outbound queue 都必须有界；
- ClientState 不能静默丢弃；瞬态失败只保留当前lease最新一份boxed完整pending snapshot，新完整状态覆盖旧pending，不建立无界重试队列；
- 每lease复用refresh interval进行5秒延迟重试，reconcile与materialize共用连续失败计数，第3次失败终止lease；成功恢复低频刷新，backoff期间Dirty合并到下一次重试，不绕过延迟增加数据库压力；
- authority fence、Evict、Replace和Clear保持原有语义；fence／eviction立即终止lease，Replace丢弃旧pending与计数；
- 重复 Dirty 可以合并，但mailbox饱和不能丢失尚未观察的Dirty状态；
- Active Client每30秒发送携带exact session ID的Ping；Server只由该Ping推进一分钟Client silence deadline，超时即清除lease；
- outbound queue满时终止 lease；
- 不为每个资源创建 channel；
- 不创建持久化网络 outbox。

## 12. 目标数据库

### 12.1 基础原则

- 单Server进程使用两个独立SQLite文件：业务库保存authority／intent及业务恢复状态，日志库默认在同目录的`natsume-journal.db`保存有损诊断历史；独立migration、连接池和事务，不跨库建立FK；
- 既有 V2 预发布 initial migration 属于该基线；平台扩展的 schema 演进和已部署数据保留单独审阅，不自动沿用重写 initial 或清库策略；
- SQLite只表达typed column、`NOT NULL`、PK、FK、UNIQUE和索引；
- 禁止用数据库`CHECK`承载UUID格式、长度、枚举、状态组合、时间范围或presence等业务校验；
- 所有持久化值必须先通过owning component的Rust validated type和事务规则；业务读取到非法历史值时fail closed，日志坏行只呈现有界`Unreadable`，不返回原文；
- 业务库不用通用 resource、event-sourcing、operation、JSON payload 表；日志库的封闭事件JSON不承担业务authority或重放恢复；
- 不持久化 `ServerStateSnapshot`/ConcreteTarget blob；
- 不持久化 Device Control lease；打印自身的领取归属、恢复和 fencing 事实由 Print Component 持久化，不复用 control lease；
- 不持久化原始Client Input/Actual projection；只有参与恢复或replay fencing的accepted input字段才进入owning component的current-fact表；
- 不建立 global revision counter；
- 业务 revision/epoch 只在资源确实需要 fencing 或 transition 时存在；
- Client 报告的 stale ID 合法，因此 reported credential/binding/context ID 不建立 authority FK；
- 时间统一为 UTC epoch milliseconds；
- UUID 使用 canonical UUIDv7，wire Session ID 例外为 16-byte network-order。

运行期数据库读写在进入 `spawn_blocking` 前先取得 Database-owned 异步许可；同一连接池的所有Database clone共用与池容量相同的许可，业务库10个、日志库3个，两库不共用许可。排队、blocking executor等待和取连接共用30秒获取预算，超时沿用既有持久化错误。两库均使用WAL和`busy_timeout=5000`毫秒；业务连接启用`foreign_keys=ON`，日志连接显式设置`synchronous=NORMAL`，在新文件创建Diesel migration表前设置`auto_vacuum=INCREMENTAL`，并核验这些pragma。两套migration定义的业务表与日志事件表使用STRICT，业务值校验仍在Rust。许可随阻塞闭包存活，连接归还和事务结束后才释放；调用方取消不能提前释放正在排队或执行的阻塞工作许可，也不回滚已经开始的事务。等待异步许可时取消则不执行SQL。

两套schema位于`diesel/{business,journal}/`，分别嵌入各自migration；业务类型入口仍为`crate::diesel_schema`，日志为`#[path]`引入的`crate::journal_schema`。目录和生成规则见§17.2。

Database 使用私有 `TransactionTimings` 独立采集三段等待时长，并继续向 debug 级 `db.transaction` span 记录静态 `db.operation`（read／write）及微秒耗时：`db.permit_wait_us` 为异步许可等待，`db.pool_wait_us` 为连接池 checkout 等待，`db.write_lock_wait_us` 为 IMMEDIATE 开始前的等待（失败时记录该次尝试耗时）。事务结束或获取失败时，三段已采集等待之和严格大于 `TRANSACTION_WAIT_INFO_THRESHOLD`（100 ms）才输出一次 INFO 事件 `database transaction wait exceeded threshold`，包含固定 `code=db_transaction_wait`、`db.operation`、`db.result`（ok／error）、三段等待和 `db.total_wait_us`；未到达的阶段省略。总等待不计入阻塞执行器排队和事务业务执行时间。阻塞工作在连接归还后、原 dispatcher 与父 span 内输出事件；调用方取消后，已经启动的阻塞工作仍在实际结束时完成记录。事件不记录 SQL、bind 参数、业务结果或错误正文。

### 12.2 目标表与 mutation owner

| 表 | Owner | 关键约束 |
|---|---|---|
| `site_identity` | 历史 schema | 当前运行路径不读写；Client 身份派生不依赖此表 |
| `operator_accounts` | Operator | username unique，role封闭，credential revision正数 |
| `operator_sessions` | Operator | 只存cookie hash和绝对过期 |
| `operator_invitations` | Operator | 单次注册授权、固定role、签发admin、token hash、创建时间与7天绝对过期；未注册时不创建账户 |
| `operator_password_resets` | Operator | 绑定Operator ID、签发admin、token hash与1小时绝对过期；每账户至多一条current链接 |
| `organizations` | Contest/Import | school ID 稳定分配，name key unique；Import 唯一修改者 |
| `teams` | Contest/Import | account PK/FK，关联 Organization；Import 唯一修改者 |
| `seats` | Contest/Import | seat code unique |
| `accounts` | Contest/Import | username unique，credential revision正数 |
| `server_vault_records` | Contest/Import + Vault | account PK/FK，一账户一current ciphertext |
| `account_mappings` | Contest/Import | Seat与Account一对一current mapping |
| `pending_import_candidate` | Contest/Import | singleton、非秘密、可过期 |
| `devices` | Device | revoked历史可共享HWID；每HWID至多一个non-revoked |
| `device_control_keys` | Device | public key PK；每Device一个current |
| `gateway_credentials` | Gateway | 每Device一个current generation及其accepted CSR/grant |
| `binding_negotiations` | Binding | 每UNBOUND Device一个current negotiation及最新拒绝元组 |
| `device_bindings` | Binding | Binding/Seat/Device唯一occupancy |
| `workstation_spares` | Binding | 备用机编号及首次指定时的 Home 重置目标编号 |
| `workstation_replacements` | Binding | 按原绑定编号保存原设备、新设备和新绑定编号 |
| `runtime_config` | Runtime | singleton canonical HTTPS origin |
| `device_session_targets` | Session | 每 Device foreground target/terminate epoch |
| `device_home_targets` | Home | 每Device reset epoch |
| `device_power_targets` | Power | 每Device shutdown epoch 与服务器绝对 deadline |
| `target_submission_receipts` | TargetSubmission | operation ID 全局唯一；操作者、规范化请求、逐设备结果 |
| `workstation_batches` | TargetSubmission | 提交时间、动作、关机期限和本次受理设备的目标版本 |
| `workstation_foregrounds` | Session | 各设备前台目标发生变化时递增的版本 |
| `workstation_environment` | Device | 管理员确认的客户端版本和 Home 模板基准快照 |
| `print_sources` | Print | 独立 source token hash 与撤销状态 |
| `print_requests` | Print | source/request ID 联合主键，受理快照与生成失败状态 |
| `print_documents` | Print | durable ready sequence、PDF hash/大小/页数及初始队列快照；无 PDF bytes |
| `print_jobs` | Print | 每文档一条 current 队列状态、尝试预算及重新排队次数 |
| `print_attempts` | Print | 每次领取的精确 attempt、租约、Job ID 与结果 |
| `print_claims` | Print | client/request ID 联合主键，领取重放幂等 |
| `print_printers` | Print | 配对期限、current client/token hash 与确认状态 |
| `journal_events`（独立日志库） | JournalComponent writer | STRICT；自增ID为入库顺序游标，UTC-ms为发生墙钟；封闭kind/category/severity、可选typed关联列、带版本details ≤2 KiB；只追加及按保留／预算删除，无业务FK |

`journal_events`索引由日志库migration定义：`(device_id,id)`和`(actor_operator_id,id)`为非空partial index，另有`(kind,id)`、非空`operation_id`／`request_id`索引及`occurred_at_ms`索引。组件只向队列投递事实；追加和裁剪由JournalComponent写端通过私有JournalDatabase执行（含关闭时尽力写终止标记），查询协调者只读。

receipt 与成功 Target 在同一事务提交；空集合和全部拒绝也保留 receipt。记录随当前比赛数据库 保留，不随 logout、Device revoke 或删除而级联删除，不提供自动过期或批次历史页面。

具体列由 Proto 和组件 typed facts推导，但以下 shape 已冻结。

### 12.3 Enrollment 与 control key

业务库不保存Enrollment attempt、pending review、approval或denial。日志库可记录review／审批事实，但不能用于恢复pending或activation authority。`device_control_keys`只保存已激活authority的public key、Device、current/terminal状态和时间，不包含`enrollment_id`或review关联。

`device_control_keys`不需要global authority revision。current key由partial unique index表达。Replacement activation事务原子supersede old、activate new并保留历史。已提交activation的恢复通过“proved Machine Hardware ID + exact current public key”查询完成，不依赖attempt记录。

Provisioning window同样不落库；每次Server启动都构造closed状态，要求人工审批。open/close请求改变当前进程内的自动审批策略；开启时通知仍在线的待审连接执行自动审批。

### 12.4 Gateway

`gateway_credentials` 合并 generation、CSR 与 grant：

- `device_id` primary key；
- unique current `credential_id`；
- accepted exact CSR DER；
- exact leaf DER。

不存在terminal row或独立status。Replacement在同一Device row原子换入新`credential_id`并清空CSR/grant；旧generation不保留。CSR hash、leaf hash、serial、validity与certificate policy都从exact DER或当前issuer policy派生，不复制为数据库列。字段presence和状态组合由Gateway组件的Rust validated types与事务规则保证。Gateway不再引用Enrollment。

如果未来实现Client实际执行的CRL/OCSP撤销，再为撤销authority增加独立最小ledger；当前不为尚不存在的撤销机制保留certificate history。

### 12.5 Binding

`binding_negotiations` 保存：

- `device_id` primary key；
- unique current `negotiation_id`；
- 最新被拒绝submission的epoch、Seat与bounded error code。

没有submission时后三项同时absent。拒绝事务一次性写入完整三元组；`BindingEvaluation.submission_epoch`直接取该submission epoch，不单独复制。接受事务删除negotiation并创建Binding，因此不需要status或历史row。

`device_bindings` 保存：

- `binding_id`；
- `device_id`；
- `seat_id`。

Binding成功后旧Input由“没有current negotiation”自然fence；Unbind会创建全新negotiation ID，因此accepted negotiation/epoch不是current authority。Binding Target中的Account和密码始终从current Seat→Account mapping与vault读取，不复制到Binding authority table。

### 12.6 Client component state不落库

完整ClientStateSnapshot先在DeviceActor边界整体校验，再依次交给组件：

- Gateway接受的exact CSR直接进入`gateway_credentials`；
- Binding被拒绝的最新submission直接进入`binding_negotiations`，接受则进入`device_bindings`；
- Runtime、Session与Home只持久化Server target；
- 原始Input经整体校验和组件消费后丢弃；latest Actual与receive-time只保留在当前 DeviceActor lease内存，lease结束即丢弃。

Server重启会丢失所有Client observation，但同时也会使所有lease失效；Client重连后的fresh barrier要求重新发送完整snapshot，因此不影响恢复、Resolve或transition completion。旧Actual不得参与新lease决策。

控制与convergence查询只读取durable authority和当前在线Actor状态。离线last-seen及连接时间线从独立journal重建（§15.1.7、§15.4）；ActualChanged只记录封闭状态的基线／变化，不持久化完整Actual，也不得参与控制正确性。

### 12.7 必须删除的旧表和字段

flag day 必须删除：

- `commands`；
- `observed_device_states`；
- `credential_bundles`；
- `device_tokens`；
- 独立 `gateway_certificates`；
- 旧 `enrollment_requests` 混合状态；
- 所有 Command delivery/status/fingerprint/payload字段；
- 所有 Bundle/Ack/deadline字段；
- 所有 authority/global revision字段；
- Gateway 与 Enrollment 的耦合 FK。
- 所有`*_client_states`持久化projection及其session/receive-time字段。

不要为这些删除项保留 compatibility table、view、adapter、feature flag或 `reserved` wire字段。

### 12.8 日志库的保留、预算与故障边界

日志是append-only诊断流，不修改已有事件内容；保留与磁盘预算允许删除历史，不构成审计账本。默认保留30天、最多2,000,000行，DB＋WAL＋SHM预算512 MiB，文件系统可用空间下限1 GiB；配置和独立备份／恢复见[运维手册§8.5](operations-deployment.zh-CN.md#85-operational-event-journal日志库)。日志库不参与业务事务，业务启动、恢复、授权和控制决策都不依赖日志可用或完整。

writer启动时及每5分钟COUNT校准行数估计并按发生时间清理过龄行；成功插入／删除按实际行数更新估计，仅估计超过max_rows时裁剪，普通批次和预算预裁剪不重复COUNT；每次短事务最多选出并删除5000个ID。正常写入的磁盘采样最多每秒一次；用量超过预算80%时预裁剪并做PASSIVE checkpoint，达到预算或可用空间低于下限时paused，停止普通事件插入并计丢弃。暂停期每秒裁剪最旧批次、尝试TRUNCATE checkpoint及增量vacuum；只有用量低于预算60%且可用空间达标才恢复。checkpoint不完整或维护失败进入tracing诊断。预算是采样后的写入门限，不是磁盘硬配额；两文件仍可能共享文件系统，不能把独立文件理解为完全资源隔离。

日志尚未打开或打开失败为degraded：业务Server继续启动，事件计丢弃，writer每60秒重试打开；不补写已丢弃事件。paused表示池已打开但预算阻止写入；`JournalPaused`保留发生时间，恢复时尽力与`JournalResumed`一起入库。投递、丢失与关闭契约见§16.3；读侧缺口和健康状态见§15.1.7。

## 13. 数据库与事务纪律

现有 `Database::read` 和 `Database::write` 可继续作为 SQLite 基础设施：

- 阻塞 Diesel 工作在 `spawn_blocking`；
- 实际mutation及必须持久化的首次初始化使用短`IMMEDIATE` transaction；上述materialize稳态读取使用`Database::read`，可由缺行表达的无操作默认值不写入；
- 不得跨 `.await`、网络、CA、Vault文件I/O、Caddy或D-Bus持有事务；
- 组件内部 table adapter可以保持“一函数写一表”；
- 组件 application method负责同一组件多表原子组合；
- read model可以 JOIN 多表，但必须只读、显式命名、索引可验证。

跨组件 partial commit 是设计允许的恢复状态，不使用补偿事务。业务库与日志库之间没有跨库事务；业务commit后投递事件，可观测性写入失败或丢失不回滚、不改变业务提交结果。

Operator HTTP response、WSS发送和 Dirty notification均发生在 commit 之后。网络失败不能回滚 durable authority。

## 14. Client 目标架构

本节定义 Linux 工位控制端；独立打印／拍照应用见第 23 节。工位 Server Component 与 Client Reconciler 分别实现。双方只共享 [`natsume-workstation-protocol`](../crates/natsume-workstation-protocol/src/lib.rs)。 该crate只拥有Protobuf schema、生成类型、descriptor、canonical cryptographic transcript、薄签名/严格验签操作和确属wire grammar的helper；它不提供全envelope semantic validation，也不拥有authority key选择。 `prost`负责decode与wire类型约束，Server/Client各自在所属admission、component或 reconciler边界校验业务presence、ID、epoch、state组合和cross-field不变量。

### 14.1 Client-local concrete implementation

Gateway和Binding各自由所属concrete implementation生成、持久化并重放协商输入；六个 target资源各自暴露具体的`reconcile`与`observe`方法，由`SnapshotReconciler`按固定资源图 直接调用。当前没有第二种实现、运行时替换或多态消费者，因此不建立统一 `InputProvider`/`Reconciler` trait、dynamic registry或resource-erased payload。

具体实现可以在确有需要时把纯`plan`、副作用执行和`verify`分离。成功Actual只能来自 durable artifact或真实runtime重采样，不能直接复用apply返回值。

Daemon 独占 Client 部署配置的读取与解析；在身份预检成功后、控制连接和桌面预备前，将从 `/etc/natsume/config.toml` 解析出的 `[site].gateway_hostname` 通过固定 `ConfigureLocalGateway` 能力传给 Helper。Helper 只校验传入域名的合法性，再同步本机 `/etc/hosts` 的 Gateway loopback 映射、`/etc/firefox/policies/policies.json` 的主页和比赛书签，以及 `/etc/natsume/submit.env` 的公开提交地址；不读取或解析 Client 配置，不接受任意路径或文件内容。镜像提供 Firefox 基础策略、CA 信任及读取提交配置的 `submit` 启动器，部署域名由 Natsume 启动时派生，修改配置后重启 Daemon 生效，已运行的 Firefox 需重新打开。此能力不依赖 Enrollment 或 Server 在线，不触碰 teams Home。

Helper 仅替换 hosts 的 Natsume 标记区块，清除其他行中当前 Gateway 名称的冲突别名，保留其余地址、别名和注释；改名时清理旧受管映射。Firefox 保留无关策略、CA 和书签，迁移 `Contest Site` 工具栏书签、主页，以及已有的旧 Gateway/镜像默认 domjudge 通知许可。`submit.env` 由 Helper 独占生成，内容仅为 `SUBMITBASEURL='https://<gateway_hostname>/'`，权限为 root:root/0644；不包含账号、密码或 Cookie，不是第二份部署输入。Helper 逐级检查三个文件的父目录，要求目录归 root 所有，且不允许组或其他用户写入。输入损坏或不可信时明确拒绝，不覆盖现有文件。三个文件分别原子替换：先写 Firefox 和提交配置、最后写 hosts，失败可幂等重放，重复启动不重写内容和权限均未变的文件。

镜像的 `submit` 启动器每次读取上述公开配置，以系统 Python 执行固定版本的 DOMjudge 脚本，保留上游命令行参数和交互确认；仅为该进程设置 Local Origin CA 的 `REQUESTS_CA_BUNDLE` 和包含 Gateway 域名的代理绕过配置。CLI 不持有 Binding 密码，不依赖 Firefox 登录或 teams Home 中的 `.netrc`；API 请求沿用 Caddy 的 READY/BLOCKED 与凭据更新流程。

### 14.2 不创建共享 component crate

Server和Client都直接使用各自的concrete method；双方职责和dependency完全不同，不共享 component interface。

暂不创建 `device-control-model`、`core` 或 `shared-components`。完成 Gateway 和 Binding 双端实现后，只有出现至少两个真实消费者使用的完全相同纯逻辑，才允许提取具体命名的共享 crate。共享 crate禁止依赖：

- Diesel/Axum；
- Tokio orchestration；
- Vault/CA；
- 文件系统、Caddy、D-Bus、Slint；
- Server或Client concrete component。

### 14.3 Client effect ordering

Daemon 可以有一个有界 effect executor，但它处理 latest target计划，不是 Command queue：

- 新完整 `ServerStateSnapshot` 通过验证后原子替换当前 target；
- 与current/queued完全相同的target不替换plan；资源返回的Actual与本地重试判断独立，`Ok(snapshot)`不代表已经收敛，Actual去重只控制上报；
- active lease内保留最近的target；资源明确要求重试时，单一调度器以1秒起步、指数增长至30秒封顶，每档在50%～100%范围内加入抖动；期限从本轮完成时计算，到期且本地执行器空闲后重跑同一target，不依赖新的Server消息或变化Actual；
- Daemon 通过系统总线订阅 logind 的 `SessionRemoved` 和 systemd 的 `JobRemoved`，后者只匹配 waiting、contest 两个固定准备单元。zbus 校验发送者属于对应服务的当前总线名称所有者。提示只将已有重试期限提前到原期限与 75 毫秒后的较早时间，退避档位保持不变；执行中的提示保留到本轮完成，下一计划启动前清除旧提示。重试沿用 `refresh_plan` 和 `start_plan` 完成全部检查，通知缺失时继续使用指数退避；
- 相同target不会重置或绕过重试期限，等待Server回应也不阻止到期重试；新target清除旧重试期限并通过原有fence替换计划，断线清除该lease的全部重试权限；
- 资源自行区分临时依赖故障、等待外部输入和安全拒绝；Helper的Session/Home能力用明确的`Unavailable`与`Rejected`错误交接这一判断，不解析错误文本；未知错误保持拒绝，损坏记录、不受管挂载等不因重试绕过安全检查；
- 已无本地待重试工作时停止计时，继续observe；Client发布变化Actual后仍允许Server用相同target触发一次重新检查。重试复用既有epoch与durable progress，Session pending只绑定原先捕获的确切会话，completed epoch只在durable completion后推进；
- 旧 plan在副作用之间检查cooperative fence；该fence不声称取消已经发出的外部操作；
- 新目标排队后，旧计划成功或按要求取消时，Daemon 丢弃旧结果并启动新计划。旧计划执行失败或任务异常终止时，Daemon 记录错误并结束当前 lease，确认 Caddy 为 BLOCKED 后再重连；
- Caddy子进程、Admin HTTP、local TLS采样和D-Bus method各有10秒deadline；Caddy子进程超时时kill-on-drop；
- D-Bus deadline只把结果分类为未知，远端调用仍可能完成；后续plan必须通过durable progress或重新观察继续收敛；
- 资源副作用按安全依赖排序；
- Session/Home 按 §9.5～9.6 的双会话恢复顺序收敛，呈现只取最新 foreground_target；保持具体 reconciler，不新增通用操作队列；
- Gateway数据面先BLOCKED，再变更credential/config；
- password不进入非秘密LKG；
- 重启从durable input/artifact/completion重新采样并收敛。

Helper进程由systemd独占监督；`Type=dbus`以取得`org.natsume.Privileged1`作为启动就绪条件，不安装D-Bus activation service。`Restart=on-failure`、`RestartSec=2s`和`StartLimitIntervalSec=60s`/`StartLimitBurst=5`使异常退出后延迟重启，并限制60秒内最多5次启动（包括首次和手动启动）。触发限制后不再自动尝试；修复故障后显式`reset-failed`并启动服务。`systemctl stop`是维护停机，不触发自动重启。

Daemon保留对Helper的`Requires`/`After`启动依赖；运行期通过原system bus连接重新创建指向well-known name的代理，Helper更换bus owner不改变Session/Home的持久化epoch或pending确切会话。观测失败终止active lease时，仍先确认Caddy为BLOCKED再重连；不能确认BLOCKED则失败退出并触发现有Caddy硬终止。新lease从本地重新观测，旧Actual不跨lease复用。

Daemon 在等待重连、握手和控制会话期间持续监测系统总线连接。连接断开时，Daemon 结束当前控制会话，撤销 Binding 提交权限，确认 Caddy 为 BLOCKED 后失败退出。systemd 重启 Daemon，重新建立总线连接、注册本地服务并恢复信号订阅。

### 14.4 Client 离线诊断证据

Daemon 在配置、硬件身份和 credential 初始化之前建立 best-effort 诊断发布器，将固定 typed 白名单报告原子写入 `/run/natsume-diagnostics`。`latest.json` 保存最近报告，`last-failure.json` 仅在报告包含失败时更新；新的 Daemon 实例启动或恢复正常不得清除上一实例的最后故障。目录由 Client tmpfiles 创建，natsume 独占写入，非秘密报告允许本机读取；报告不跨 boot 保留。该目录独立于 identity/control/keys/state，不参与 identity-bound artifact 扫描，不授予身份、Binding、Gateway 或 Session/Home authority。

报告记录采集时刻的历史状态，boot、Daemon instance、PID、采集时刻和序号标明所属实例。Agent 将当前 Device1 注册/快照观察与最近报告、历史失败分开呈现，不显示历史重试倒计时，不将 Hardware ID 代作 Device ID。没有可用报告时，二维码只含带 `agent_observation` 标识的固定本地观察。

Agent 在自身进程内独立、有界地读取两个固定报告，不读取部署配置或 credential，不写入诊断目录。读取使用 nofollow/nonblocking 目录/文件句柄，核对固定 natsume owner、目录 0755、常规文件 0644、16 KiB 上限、当前 boot、格式版本、固定字段/枚举和安全字符串；symlink、非常规文件、错误归属或权限、未知格式和损坏报告只产生固定读取分类。用于 natsume UID 解析的 `/etc/passwd` 及父目录同样检查可信 root 归属，不接受组写／其他用户可写的父目录；拒绝此类路径不影响业务身份判断，也不自动修改现场权限。两个报告保持独立，选择一份完整最近报告，无可用最近报告时才选历史失败，不拼接跨文件快照。二维码从校验后的 typed 字段重新序列化，最多 2300 bytes；必要时仅省略事件并明确 `events_truncated`，仍超限则明确不可用。采用 ECC L、四模块 quiet zone 和整数模块栅格，不依赖在线 URL 或上传。

当前 Binding/pending、已绑定队伍和恢复后的在线快照优先于历史诊断；后台报告刷新不重绘这些页面、不抢输入焦点。诊断只是不可输入 Waiting 的内容，不因诊断分类把健康原生全屏首帧判为失败，也不从报告推导就绪：仍由当前认证 lease、UI revision、实际显示器尺寸和实际渲染确认。内容切换撤销旧帧，并以 Agent 本地渲染代次排除同一 UI revision 的旧回调，不改变 Daemon 的恢复预算或就绪协议。

Daemon 与 Agent 保持独立启动，不增加接收 readiness、ACK、启动排序或等待退出。发布失败只输出固定诊断，不覆盖业务错误、不改变 retry。Active 终止先完成 Caddy BLOCKED，再发布终止证据；无法确认 BLOCKED 时跳过诊断文件写入，立即错误退出以触发现有 Caddy 硬终止，仅保留固定日志分类。两个文件分别原子替换。

Helper 的 `DeriveMachineIdentity` 从同一次采集和冻结 policy 返回派生结果及三个来源的状态；quorum 不足和平台不支持为 typed outcome，transport 失败仍为 typed error。原始硬件值、normalized value 和逐来源稳定哈希不出 Helper，不进入日志或报告；Hardware ID recipe、2-of-3 和聚合 quality 不变。Daemon 只在原身份 gate 通过后读取 credential，诊断不得提前访问私钥或完整 manifest。

诊断格式和本边界分类由 `crates/natsume-workstation-ipc/src/diagnostics.rs`、`machine_identity.rs` 及对应 adapter 拥有，不建立跨 HTTP/WSS 的全局错误 registry。字段只包含版本、阶段、固定错误分类、来源状态、canonical ID/IP、公开信任根指纹、已安装 Device ID、已校验 peer error token 和有界结构化事件；不复制错误 Display/Debug/source chain、headers/body、配置正文、硬件原值或秘密。报告存储上限为 16 KiB、12 条事件；二维码另受上述 2300 bytes 限制。

到控制 IP 的 `/proc` route entries、接口 flags/carrier 和 next hop 只作为只读观测，不发送探测包。身份预检和每次连接尝试边界采样，网络证据带独立 boot-relative 采集时间。无法采集时保留 unknown，不为诊断改变连接超时、握手或恢复行为。

## 15. Operator、Import 与业务 API

### 15.1 Operator

角色固定为 `admin` 和 `viewer`，所有admin权限相同。Web Operator与DOMjudge Account分别管理，使用独立的Panel入口。Operator领域事务、`/api/v2/operator` HTTP API和Panel用户管理及密码流程已实现。

#### 15.1.1 认证与密码

Operator账户与session在Server数据库：

- password使用Argon2id PHC；
- `operator_accounts.credential_revision`从1开始，只由Operator组件在修改或重置密码事务中递增；
- 登录读取PHC与revision，在事务外完成Argon2验证，再以exact expected revision条件插入session；零行表示凭据已失效，返回认证失败；
- 修改或重置密码原子更新PHC、递增revision、删除该账户全部session及未使用的密码重置链接；相同密码重置也递增，溢出或任一步失败均回滚；revision fence未完成的登录，删除操作撤销已签发session，session不保存revision副本；
- 登录用户名为1～128 UTF-8字节，密码最多1024 UTF-8字节，不截断或规范化；非法字段返回400。已有密码登录不套用新增的设密码策略；
- 登录、注册、链接重置和本人改密共用最多4条在途密码操作的容量，读取账户或授权前立即尝试取得许可；满额返回503与`Retry-After: 1`，不设匿名等待队列。许可依次随数据库读取、Argon2验证/hash、最终写入的阻塞任务及其结果存活，请求取消不能提前释放排队或执行中的容量；
- session cookie明文只在浏览器与响应，数据库只存SHA-256；
- 绝对过期，不滑动续期；
- logout删除当前session；修改或重置密码删除该账户全部session；
- first admin由TTY-only `bootstrap` 创建；
- 后续新账户只由邀请注册创建，不提供管理员直接设置新用户密码的入口；
- password recovery支持admin签发单次重置链接，并保留TTY-only `reset-operator-password`作为运维恢复入口；
- serve不隐式创建账户或vault key。

注册、本人修改密码、Web重置和TTY bootstrap/reset的新密码统一为16～1024个ASCII字符。 允许`A-Z`、`a-z`、`0-9`及以下精确特殊字符集合；至少包含一个数字和一个特殊字符， 不额外强制字母或大小写组合，不允许空格、其他空白、控制字符、中文或集合外字符。 密码原样处理，不trim或规范化；密码确认必须完全一致。

```text
!@#$%^&*()-_=+[]{};:,.?/~
```

新注册用户名为1～128 UTF-8字节，拒绝首尾空白，不自动trim或规范化，区分大小写并全局唯一。 既有用户名和密码不在升级时改写。删除后用户名可再次注册，但新账户使用新的Operator UUID， 不会继承旧账户的session、密码重置链接或Target submission receipt身份。

#### 15.1.2 用户管理与授权边界

所有请求调用者的 Operator 管理员角色检查只由 HTTP 中间件负责：受保护路由先验证当前 session／账户，再由 `middleware::require_admin` 检查角色，未认证返回 401，viewer 返回 403，均在读取请求体之前拒绝。业务组件不重复校验调用者角色，也不接收仅用于角色门禁的 Operator 身份；只传递实际业务所需的目标、签发者或本人 Operator UUID。

Operator API及Operator公开认证流程的mutation审计固定层次（外→内）为`complete_mutation` → audit → principal authentication → authorization → handler。`complete_mutation`先取得`ServerLifecycle`准入并由进程持有任务，保护认证、业务提交、领域事件和publish运行至完成；audit在该任务内建立`RequestAudit`，共享状态只保存有界typed ID和已认证actor，锁不跨await。未通过关闭准入的请求由completion入口使用同一审计记录逻辑发出503结果。

审计范围仅包括Operator认证路由和Operator公开认证流程（session登录／登出、邀请注册及inspect、密码重置及inspect、本人改密）；Print Client／Source认证路由、机器配对／确认及未挂载路径不产生审计记录。范围内的非GET／HEAD请求在完成后尝试发出一个`OperatorRequest`，包括401、403、400、405、取消调用方后的真实完成结果及panic→500；GET／HEAD不产生通用请求记录。panic由现有任务边界脱敏为500，审计完成guard在展开时记录同一静态错误分类，不读取panic payload；调用方取消不取消已获准的mutation，也不额外伪造一次取消记录。

`MatchedPath`只映射为封闭`AuditRoute`，路由清单测试约束所有Operator mutation及Operator公开认证mutation都有映射，并证明Print Client／Source路由没有映射。Photo 管理员创建来源、签发配对码、重置绑定、更新来源状态也在审计范围内，分别映射为 PhotoSources、PhotoPairingCode、PhotoEnrollmentReset、PhotoSourceState，并只关联 typed PhotoSource ID；Photo Client 配对／确认／下载／完成不属于 Operator 审计。新来源创建成功后 handler 补记返回的来源 ID，配对码、token、公钥和请求／响应正文不写入详情。targets按route解析canonical UUIDv7／正序号，非法值省略，未分类路径不审计，不回退原URI、query或路径文本。handler只从已经校验或提交的结果补充operation/result ID，不重新查询业务库；targets去重并最多保留16个，保证details的2 KiB上限，批量操作的完整逐设备事实由`TargetSubmitted`及共同operation ID关联。`ApiError`只在response extensions附加封闭`ApiErrorCode`和编译期static cause，供audit写入可选`api_code`／`cause`；不读取错误title、source chain、headers或body作为事件内容，不改变既有响应格式。

Auth事实只由`OperatorComponent`发出：成功创建session后记`AuthSucceeded`，仅登录尝试失败记`AuthFailed`，按invalid credentials／rate limited／infrastructure封闭分类；普通会话校验无论成功、过期或无效都不产生认证事件，mutation的401由`OperatorRequest`记录。删除确实存在的session后记`LoggedOut`，重复或未知logout只保留请求记录；本人改密、重置签发／消费及邀请注册在各自提交后发对应事件。logout和reset completion从原有查询／事务结果返回已知Operator ID，不新增认证或用户名查询。事件不保存尝试登录名、密码、token、session credential或响应中的秘密。离线CLI bootstrap／password reset继续使用数据库边界，不打开或写入journal。request span中的有效trace ID在`RequestAudit`创建时一次捕获，随后显式传给所有auth／domain事件及最终请求记录，包括panic和关闭准入拒绝路径；没有有效OpenTelemetry上下文时省略。


最后管理员保护、用户名唯一性、当前密码、归属、来源／客户端认证与撤销及链接有效性仍由所属组件维护，涉及并发的约束保留在事务内。邀请与密码重置的持久签发者资格是链接业务规则，不是当前请求调用者角色门禁：创建、重新生成、检查和消费链接时，在事务内查询签发者仍存在且为 admin；资格丧失返回链接不可用，而不重新判定调用者 403。这避免已通过中间件的迟到签发在降级后留下将来升级可能复活的链接；其他已授权在途操作允许完成，但仍须满足各自业务不变量。

- admin可以查看用户列表、修改固定角色、删除用户、管理邀请和签发密码重置链接；viewer不能进入用户管理或调用其API。两种角色都可以修改本人的密码；
- 不增加停用状态、可配置角色、邮箱、邮件发送、用户名修改或用户操作历史页面；
- 最后一个已注册admin不能被删除或降为viewer，未消费的admin邀请不计入admin数量；检查和变更在同一短写事务内执行，并发变更不得使admin数量归零；
- 存在其他admin时允许删除自己或将自己降为viewer。删除自己结束本人的登录，降级后按viewer展示和授权；
- 每个受保护的新请求读取当前账户、session及角色。删除账户级联删除session，修改角色从后续鉴权生效；
- 撤销以数据库commit为边界：commit后开始鉴权的新请求不能使用已撤销身份或旧权限；已通过鉴权的在途请求允许完成，不增加全局操作中止机制；
- 删除Operator不删除Target submission receipt，也不改变DOMjudge Account、Seat、Binding或Device状态。

#### 15.1.3 邀请注册

admin指定固定role生成邀请，受邀人自行选择用户名和设置密码；拿到链接的人可以使用， 不绑定邮箱或预先指定的用户名。首次bootstrap例外保留，其后新账户均通过此流程创建。

- 每条邀请只允许成功注册一个账户，固定7天绝对有效期，时间和token hash持久化，Server重启不延长有效期；
- 邀请role生成后不可修改。角色更换需要撤销旧邀请并生成新邀请；
- 打开、检查链接、用户名冲突或表单校验失败不消耗邀请；创建账户和消费邀请必须在同一事务内提交，并发消费至多成功一次；
- 邀请列表只包含尚未使用的邀请，包括过期项，展示固定role、创建人、创建时间和有效期；过期项可重新生成或撤销；
- 注册成功或撤销后从列表移除，不建立邀请历史页面。邀请生成时不创建占位账户；
- 链接明文仅生成时返回并供复制；刷新或重新登录不能重新取得原链接，遗失后重新生成；
- 重新生成由执行该操作的admin重新签发，在同一事务中撤销旧授权、创建新UUID/token并重新计算7天有效期，role不变；
- 签发admin被删除或降级时，其未使用的注册邀请和密码重置链接全部失效；已注册账户保留；
- 消费链接时在最终写事务中重检有效期、签发者当前admin身份及token仍存在，不允许降级后再升级使旧链接复活；
- 已登录浏览器先退出再注册；成功后返回登录页并提示注册用户名，不自动建立或切换session。

#### 15.1.4 密码修改与恢复

- 本人修改密码必须验证当前密码，新密码执行统一策略；验证与hash在事务外执行，最终事务以当前credential revision复查，不能覆盖并发修改后的凭据；
- admin可为已有账户签发1小时绝对有效期的单次重置链接；每个账户至多一条有效重置链接，重新生成立即撤销旧链接；
- 重置链接绑定Operator UUID，不能修改用户名；删除账户后即失效，同名新账户不能使用旧链接；
- 签发链接本身不改变旧密码或session。成功设好新密码才原子更新凭据、递增revision、删除全部session和重置链接；
- Web与TTY恢复都撤销该账户的未使用重置链接，避免旧恢复授权覆盖新凭据；
- 已登录浏览器先退出再使用重置链接，页面显示目标用户名；本人修改密码或链接重置成功后返回登录页，不自动登录；
- 链接是秘密凭据，数据库只保存高熵随机token的hash，不保存可还原链接的明文。不进入普通日志、trace、metric、列表响应或浏览器持久化缓存；
- 公开链接检查只返回所需的role或目标用户名，不在打开页面时消费授权；公开token失败不能借会话401处理结束另一个登录代次；
- 新增注册、密码修改和重置的Argon2工作沿用有界阻塞执行、容量随工作存活和短数据库事务边界，不允许匿名请求建立无界hash任务队列。

#### 15.1.5 用户管理HTTP契约

新增接口统一挂载`/api/v2/operator`，沿用现有`/api/v2/session`登录、查询与退出。 用户列表、账户role PATCH/DELETE、邀请列表/创建/撤销/重新生成、账户的password-resets创建均需admin； `POST /operator/password/change`允许admin/viewer修改自己，body不能指定目标账户。 匿名流程使用`POST /operator/register/inspect`、`POST /operator/register`、 `POST /operator/password/reset/inspect`和`POST /operator/password/reset`，token仅在JSON body中传递。 存在有效session时这四个入口返回409 `OPERATOR_LOGOUT_REQUIRED`，先退出再继续；无效/过期cookie不阻止匿名流程。

- DTO闭合且role只有admin/viewer；账户与邀请路径要求canonical UUIDv7。SessionResponse返回operator_id、账户权威username和role，登录与查询响应对admin/viewer一致。
- 注册成功201返回新账户的operator_id、username、role，不建立session；恢复成功204不建立session。
- 邀请创建/重新生成与重置签发201仅当次返回token；普通列表不返回token/hash。检查仅返回注册role或重置目标username。
- 本人改密、自我删除成功204并清除浏览器session cookie；数据库会话撤销仍是后续请求的鉴权依据。
- Operator接口响应统一`Cache-Control: no-store`；密码与token的Debug脱敏。密码只存在于请求DTO，明文签发token只在对应创建响应中返回，普通账户与邀请列表不包含秘密字段。
- JSON表单接受合法Unicode转义；字段长度按解析后的业务规则验证，不从JSON序列化后的正文字节数推导字段上限。
- 普通字段、密码策略及确认错误400 `INVALID_REQUEST`；当前密码错误400 `OPERATOR_CURRENT_PASSWORD_INVALID`，保留当前会话。
- 用户名冲突、最后admin保护及凭据竞态分别409 `OPERATOR_LOGIN_NAME_CONFLICT`、`OPERATOR_LAST_ADMIN`、`OPERATOR_CREDENTIAL_CHANGED`。
- 无效、过期、替换、撤销、已消费或用途不符的token统一410 `OPERATOR_LINK_UNAVAILABLE`；token失败不使用会话401。
- 会话鉴权失败401，权限不足403，账户不存在404；内部故障脱敏500。共用密码容量满额503 `SERVICE_UNAVAILABLE`并提供`Retry-After: 1`。

#### 15.1.6 Web会话边界

Server路由按Public、Operator、Print Source和Print Client四类principal显式分组。模块只返回所属组的route定义，`http.rs`的组构造器统一在组边界应用一次认证；`require_admin`只检查已认证Operator的角色。Public组是显式allowlist，公开的学校Logo、配对入口及使用待确认token的打印确认握手保持原有边界；新增受保护route不依赖逐route选择认证wrapper。组认证只包裹已注册method，不包裹405或未挂载路径fallback；外层audit仅对已分类的Operator路由及公开认证流程记录非GET／HEAD的405拒绝，不审计未挂载路径或机器客户端，且不改变认证／授权先于body提取的顺序。根层HEAD拒绝、no-store、request span及mutation完成任务保持不变，审计职责与固定层次见§15.1.2。

Panel的`/users`独立于DOMjudge `/accounts`，只有admin显示导航且路由要求admin；用户角色修改和删除有确认，最后admin有明确保护反馈。邀请与目标账户重置链接由当前Panel origin生成，只有签发/重新生成当次显示和复制，刷新、离开页面或会话换代后不能重新读取。

`/register`与`/reset-password`先检查当前session；已登录时仅显示退出提示，保留尚未读取的URL fragment供显式退出后继续。确认匿名后读取用途固定的fragment token到页面内存，并replace导航清除fragment；检查与提交只通过JSON body发送token。注册展示固定role并允许自选username，重置只展示固定目标username，两者成功后返回Login且不自动登录。`/change-password`允许admin/viewer，兼容旧密码作为当前密码验证，成功后清除本地会话并返回Login。自我删除结束会话，自我降级立即按viewer展示。

这些页面的密码、token及签发响应不进入Query查询或mutation缓存、浏览器持久化存储、导航state或普通错误日志；只有非秘密列表使用既有Query缓存和轮询。页面离开或会话换代取消自己的请求，晚到的检查、签发、提交响应不能恢复链接或导航到其他页面。前端校验与Server精确密码字符集合、长度及用户名UTF-8字节边界一致，Server仍是最终权威；用户名冲突保留表单供重试，当前密码错误不结束现有会话。

Web以本地会话代次持有独立的API客户端、QueryClient和临时Import预览状态。登录成功（包括同账号重新登录）、退出成功、当前代次收到非登录请求的401，或会话轮询发现Operator身份/角色变化时，统一换代；正常轮询不换代。换代先使旧代次失效，再取消旧请求、清空旧缓存/预览并重新挂载页面，文件选择和操作提示随页面释放。旧请求和回调只能访问旧代次；旧401不能结束新会话，退出后完成的文件读取不能借用新会话发起上传，晚到响应不能恢复旧token或清除新预览。

Import预览token仅保留在创建它的当前前端会话内，页面刷新或会话换代后不继承。新会话重新读取Server的非秘密pending candidate；有权限的Administrator通过现有的丢弃、重新上传流程恢复提交。前端换代不删除Server candidate，也不撤销Server已接受的业务变更。

#### 15.1.7 Journal只读HTTP契约

所有日志端点位于`/api/v2/journal`，统一`Cache-Control: no-store`，GET不产生OperatorRequest：

| GET路径 | 权限 | JournalQuery方法 |
|---|---|---|
| `/events` | Operator；viewer默认仅Device，显式受限category／kind返回403 | `events` |
| `/devices/{device_id}/timeline?from&to` | Operator | `timeline` |
| `/device-summaries?window_ms` | Operator | `summaries` |
| `/export` | admin | `export` |
| `/status` | admin | `status` |

`events`支持重复的`category[]`／`kind[]`／`severity[]`、device、字面seat prefix、actor、operation、request和Unix-ms `from`／`to`过滤。每个读事务最多1000行，默认500，结果按ID降序；一般页以limit+1做lookahead，请求1000行时将额外ID探测放在另一短只读事务，保持事务行数上限；`before`翻旧页，`after`取头部增量；`has_more`时用`next_before`及相同after下界继续，避免一次新增超过500条时漏页。响应附writer可用性、暂停、分类丢弃的总数／起点、保留边界与main在tracing初始化后、Tokio及其他线程启动前捕获的UTC offset（分钟；失败仅在启动时告警一次并退回UTC，响应不再向OS查询）。业务显示名按页批量解析；不把尝试登录名当显示名。不可解码行只返回有界`Unreadable{id,kind}`，未知kind归一为unknown，不返回原始JSON或损坏的common columns。

时间线以ID保持因果顺序，回溯窗口前最近的lease开启／终止及必要的binding、pause快照，再分别通过device/ID索引读取设备行、通过kind/ID索引读取全局journal kinds，并按ID有序合并、去重，保持统一cursor及high-water；不使用device OR category全表扫描。Disconnect、replace旧lease、ActorStopped关闭对应session；新boot／ServerStopping只给未知终点的上界，不伪造精确断开。无终止记录的末次session仅在LiveLeaseView确认同一session仍在线时标ongoing，否则unknown；窗口前已结束的不复活。anchor同样受已捕获high-water约束；检测到窗口前的ID顺序时间回拨或不可读证据时从保留起点保守回溯。迟到终止按session关联，可修正旧区间的未知原因；无session的ActorStopped不关闭当前lease。服务端固定日志读取上界时，将查询窗口的结束时间限制在当前时刻以内。扫描时先排除窗口结束后才开始的session、可确定在窗口开始前已结束的session和窗口外的gap，再按因果顺序保留最近500个session与500个gap，超出时首个保留session标truncated_start，不声称返回完整窗口历史。返回保留裁剪、丢弃、暂停和不可读缺口，窗口截断标记及墙钟回拨标记；负时长钳为零，未知终点的duration为空。座位只取Binding提交快照，不读取当前座位来补历史。

设备概要仅按kind索引扫描窗口内连接终止事实；设备ID元数据按device索引有界分页，最后连接／终止时间按每设备最新事实作有界查询，不加载全量device类payload历史。

保留边界独立读取oldest ID／发生时间及max ID，不加载event payload；status和时间线等只需边界的查询不再构造空page。只有导出开始时在同一只读事务固定high-water ID并COUNT一次匹配条数，用于精确报告后续裁剪丢失；普通page只用lookahead判断has_more。

导出在响应前固定high-water ID及匹配条数，按有界ID页生成JSONL，响应背压只暂停只读导出任务；调用方丢弃body后停止。后续插入不进入本次导出，读取前被裁剪的匹配行在尾部metadata记录数量、保守ID范围和当前保留边界；读取失败以静态export error行结束，源错误仅进tracing。status附队列估计、具名分类dropped／write_failed／queued、全局write_failed、pause reason、末次错误分类、关闭超时计数和DB／WAL／SHM字节数及可用空间。

### 15.2 Import

导入使用固定 XLSX `Teams` 工作表，表头为 `organization_zh, organization_en, country, account, password, seat, team_name_zh, team_name_en, category`，按表头识别而非列位置。模板、无数据库解析、输入类型和工作表行列错误归 Server Import 内部。学校 Logo 文件与图像处理归 Server Contest 内部，检查通过 Web Preparation 提供。真正多消费者的纯非秘密领域值按第 17 节提取，输入格式与密码不进入公共领域包。

```text
strict XLSX parse
  → read baseline and compare passwords within the vault boundary
  → plan stable organization IDs and redacted full-roster diff
  → persist one non-secret pending candidate
  → explicit commit with reviewed XLSX and opaque token
  → revalidate baseline, candidate and password-change set
  → atomic Organization/Team/Contest/Vault update
  → delete candidate
  → dirty affected/all devices
```

规则：

- 每次上传完整名单；未出现的学校、队伍、账号、座位进入移除预览。学校由队伍行归并，不要求预填 ID 或图片字段；
- 所有单元格必须为文本，拒绝公式和 Excel 错误值。密码、账号、座位保留原文，其他字段 trim；中英文校名、队名各至少一种；国家默认为 CHN；
- account 与 category 用作 DOMjudge 导出 ID：1–36 个 ASCII 字母、数字、下划线、点或短横线，不能以点／短横线开头、不能以点结尾。运行时 Binding 的用户名校验边界保持独立；
- XLSX 最多 8 MiB，展开后最多 64 MiB，最多 10000 个数据行；解析保留的单元格文本累计最多 64 MiB，共享字符串的每次引用分别计入，在复制前检查，避免小文件通过重复引用放大内存；错误只返回实际工作表行列和固定规则，不回显单元格内容；
- 同一中文校名归并，无中文时按英文名；同校英文名与国家必须一致，允许从同校其他行补齐空英文名。首次按学校键排序生成 INST-001 起的编号；后续复用当前映射，新学校从持久化自增序号追加，删除后不复用已用编号。学校匹配名称修改表现为移除和新增；
- `organizations` 保存序号、中英文名、匹配键和国家；`teams` 以既有 account_id 为主键，关联学校并保存中英文队名、类别。Import 是这些表和 Seat、Account、mapping、credential revision 的唯一写入者；
- 预览中的 INST ID 是同一基线下的拟分配结果，不提前写业务表或消耗编号；
- pending 不含原始 XLSX、密码或密码摘要，只保存非秘密 diff、token hash、候选及基线指纹，候选有效期 30 分钟；
- 非秘密候选指纹覆盖规范化名单的学校、队伍、账号、类别、座位和计划编号；基线指纹覆盖现有元数据、学校分配序号、Seat/Account identity、mapping、Binding 占用、credential revision 与密文，取代 global revision；
- 预览只公布发生密码变化的账号名；commit 在 vault 边界内重算变化集合，任何基线、非秘密名单或变化集合不一致都必须重新预览；
- `POST /api/v2/imports` 和 commit 都直接发送 XLSX 二进制，Content-Type 为 OOXML spreadsheet；commit 使用 `x-natsume-preview-token` 请求头，token 不放 URL。管理员可通过 `GET /api/v2/imports/template` 下载模板；
- Web 在当前登录会话内持有已审核的 File 和 token，页面内导航可保留；刷新、退出或会话换代后，丢弃候选再上传。文件和 token 不进入浏览器持久存储；
- 删除仍被 Binding 占用的 Seat 必须拒绝；已占用座位的资料或账号映射变化显示具体设备供确认，Binding 仍属于原座位；
- 只为实际变化的密码生成新 nonce、重写密文并推进对应 revision。完全相同的名单不写业务数据；资料变化不修改凭据、Binding ID、Session 前台目标或 Home 目标；
- 学校、队伍、账号、凭据、座位、映射和候选消费在同一事务内提交，失败全部回滚。commit 后自动 dirty，不创建 Command，不依赖 Operator 再发 sync；
- 一次性 schema 迁移保留既有业务数据并清除旧格式待提交候选，存量队伍资料通过完整 XLSX 补齐，不自动清库。

Import 自己拥有一个重型操作名额，预览创建和提交共用；在认证、媒体类型检查之后、读取完整请求体之前立即申请，忙碌返回 503 `SERVICE_UNAVAILABLE` 和 `Retry-After: 1`，不排队保存名单或密码。查询候选、模板下载和丢弃候选不占用该名额。许可从读取请求体持续到解析及事务结束；调用方取消不能提前释放仍在排队或运行的阻塞工作，数据库成功与失败结果都携带许可直到 COMMIT／ROLLBACK 完成。

源图位于部署方配置的 `[storage].organization_logos`，按学校完整中／英文名匹配直接子文件，无 Excel 文件名字段、别名表或自动外部下载。学校资料为名单数据，图片为独立部署文件；缺图不影响导入。实际内容识别、限额、解码和 SVG 渲染归 Server Contest，拒绝符号链接和外部 SVG 资源，不带入公共领域包。目录与图片失败通过 tracing 记录路径和原因。

Logo 列表的完整校验结果由 Contest 私有缓存，已提交名单和候选共用，最多 1024 个路径， 按近期使用淘汰，不保留版本历史、图片字节、解码像素或名单权限。每次仍重扫目录、重新匹配名称， 并以可读、非符号链接的同一文件句柄检查 dev/ino/size/mtime/ctime；指纹不变才复用结果。 同路径并发未命中在既有 4 个 image workers 内串行校验并共享结果，全局缓存锁不跨 I/O。 校验前后指纹变化、临时读取错误和超过 4 KiB 的错误文案不入缓存；Missing/Ambiguous 每次重新判断。 ZIP 导出仍完整读取和校验。

Contest 提供已提交学校及导出读取边界；OrganizationDetails 是其根模块的非秘密契约，Import 保留全部名单写权限。导出从同一数据库 read transaction 读取全量学校、队伍、映射和加密 vault records，关闭事务后才解密并打包。一个 export worker 生成最多 256 MiB 的内存 ZIP；四个 image workers 处理目录观测／图像请求，阻塞 IO 和转码不占据异步控制循环。

管理员 `GET /api/v2/exports/domjudge` 返回 groups.json、organizations.json、teams.json、accounts.yaml 和当前名单中全部可用的 `logos/INST-xxx.png`。重复导出使用固定排序和持久 ID；只改密时只影响 accounts.yaml。密码只进入这份管理员下载，响应 no-store，不落 Server 临时文件或浏览器持久存储。缺图／歧义不写入导出且不阻塞；匹配到的损坏／不可读／超限图片中止整包，并给出学校、源文件和原因。所有可用 Logo（PNG／JPEG／WebP／SVG）统一输出为 64×64 PNG：SVG 先以自然画布／96 DPI 渲染，再与栅格图一样使用 Lanczos3 和预乘 alpha 等比重采样，完整居中显示，空余区域补透明边，不拉伸、不裁切；源文件及 HTTP 图片交付不改动。

管理员通过 `/organizations` 或 `/imports/{import_id}/organizations` 读取学校图像状态，候选图片接口也要求管理员权限。公开的只读 `/organizations/{organization_id}/logo` 每次按学校主键查询当前名单，并确认存在关联队伍，随后提供实际 MIME 的栅格源图或 SVG 渲染后的 PNG。公开 Logo 路由的全部响应（含200、304及错误）携带 `Connection: close`，响应发送完成后关闭HTTP连接；候选图片及其他路由保留原有连接行为。成功响应以 SHA-256 ETag 和 no-cache 重新验证，404 不缓存；后补和替换图片无需重启、重导名单或 revision/Dirty 变更。Web 显示学校 ID／源图／缩略图及状态，支持校名搜索、问题过滤和手动刷新。

HTTP Logo 的名称解析和 ETag 由 Contest 私有的 `LogoHttpCache` 保存。名称解析以当前学校的完整中／英文名为键，最多保留 1024 个唯一文件匹配；异步锁串行执行目录元数据检查和扫描，同一时刻最多生成一份目录快照；目录路径或目录的 dev/ino/size/mtime/ctime 改变时重新扫描，新增、删除、重命名和替换目录会使解析失效。Missing/Ambiguous 不缓存。公开请求每次重新查询当前学校资料，名单改名或移除后下一次请求即按新资料处理；候选路由仍读取当前待提交名单并要求管理员权限。

ETag 以解析后的文件路径为键，使用固定 16 组异步锁同步同路径首次计算，每组按近期使用最多保留 64 项，总数最多 1024。扫描和图像工作持有各自的锁直到阻塞工作结束并发布缓存，请求取消也不会提前释放锁。每次以不跟随最终符号链接的 stat 检查文件类型、8 MiB 上限及 dev/ino/size/mtime/ctime，两个时间戳均包含文件系统提供的纳秒部分。目录和文件指纹均不变且条件匹配时直接返回 304，不打开或读取图片、不解码、不渲染、不计算摘要，也不申请四个 image workers 的许可。首次读取仍以同一无符号链接文件句柄执行既有图像限额和解码，ETag 保持为响应字节的带引号 SHA-256：栅格图使用源字节，SVG 使用渲染后的 PNG。仅在读取前后文件句柄和当前路径指纹一致时保存 ETag；200 响应仍读取和验证文件，指纹一致时复用摘要。缓存只保留名称、路径、指纹、ETag 和使用时间，不保留图片字节或像素，避免 1024 张图片积累内存。候选图片始终返回完整响应并使用 no-store。

这些指纹依赖文件系统准确、及时提供元数据：同尺寸原地改写若同时落在 mtime 和 ctime 的时间精度内，或目录修改未改变可见指纹，可能暂时复用旧结果；网络文件系统的元数据缓存也可能推迟变化可见时间。建议以原子替换更新图片，inode 变化可检测保留尺寸和时间戳的替换。请求检查与文件系统并发修改之间仍存在通常的快照竞争，读取期间检测到的变化不会写入 ETag 缓存。

BoundTarget 必须包含非秘密 TeamPresentation：中英文队名、中英文校名和 INST ID；seat/account/binding_id 沿用同一 BindingContext。Binding 组件在读取凭据的同一事务中读取队伍／学校资料，缺少资料拒绝 materialize。旧部署须先用完整 XLSX 补齐资料再恢复控制连接。展示不进入凭据 revision、工件或 Binding Actual，也不参与 Client 资源目标比较。

Daemon 独立处理展示：完整目标验证成功后立即发布文字，后台从同一 Server 的公开 Logo 路由下载图像。请求使用同一 pinned Control CA、HTTPS origin，不使用系统代理、不跟随重定向。每次最多一个 HTTP 请求或图像解码，20 秒请求超时，响应最多 20 MiB，栅格限制 4096 单边／4 Mi 像素，按内容识别 PNG/JPEG/WebP 并转成 PNG；SVG 由 Server 先转 PNG。每轮下载和解码结束后等待 45–75 秒再以 ETag 重验；首次等待 0–60 秒，目标变化或重连等待 0–5 秒，均按整数毫秒均匀抽样。新通知打断等待并重新抽取变化延迟，随后下载最新目标。熵获取失败时，周期、变化、首次分别回退为 60、5、5 秒。缺图或失败不阻塞控制循环，不新增 Logo convergence。

展示记录位于 `/var/lib/natsume/state/waiting.json`（0600），仅含展示资料、归属摘要和图像摘要／ETag。归属绑定 HTTPS endpoint、Control CA、已 Enrollment 的 Device ID 与控制公钥。只读 PNG 位于 `/var/lib/natsume-display`（目录 0755，由 natsume 写入，文件 0644），waiting 可读但不可写；不授予 waiting 访问私有 state 目录。只保留当前图像，Home reset 不删除这些数据。

启动从匹配归属的缓存恢复并标离线；有效控制握手后仍须完整当前快照才能取消离线。断线保留画面；解绑先原子持久化空记录，再清除文字与图片选择；换绑立即显示新资料和默认图。HTTP/解码完成时重新验证展示代次、归属、Binding 和学校，旧下载不能覆盖新展示。缓存损坏降级为默认图或通用 waiting；缓存写入失败明确报错并关闭当前控制连接，不能声称已保存新状态。缓存不授予访问、不产生 Binding 输入，也不恢复控制 lease。

SessionUiSnapshot 携带非秘密 WaitingTeam、在线公告、Daemon 管理的图片路径和 offline 标识。文字／图片更新推进 UI revision，由现有首帧观测确认；默认图也可正常 ready。Agent 失去 Device1 时保留队伍信息和图片，清除公告并撤销 Binding 输入，重连必须重新注册；快照及首帧均携带注册 lease ID，旧 lease 的帧不能确认新注册。RegisterSessionAgent 显式检查本地协议版本 6，WSS 只接受 `natsume.control.v4`；不提供旧协议适配。Client Deb 依赖 Noto CJK 字体。

客户端全屏内容采用平面黑白网格：Binding 和诊断使用 1920×1440 浅色设计画布，Waiting 使用 1920×1080 深色画布，按实际窗口等比缩放并居中，不改变原生全屏尺寸确认。统一横向页头显示 Project Natsume、圆形头像和作者 ID 4o3F，离线文字与方形标记位于右上角。已绑定 Waiting 左侧展示学校 Logo、双语校名及大字号双语队名，右侧突出座位号；单一语言不重复显示，长名称可缩小字体、换行和滚动完整阅读，座位号保持独立可见。通用等待仍支持随包占位图。打包阶段从公开 Gravatar 资料拉取 512×512 头像，作为 Client Deb 的只读文件交付，Agent 仅在窗口创建时本地加载，不依赖运行时联网。保留原始头像像素，按当前设计画布缩放和窗口 DPI 对应的物理直径使用 Lanczos3 下采样；尺寸变化从原图重新生成，尺寸未变复用缓存，不累计缩小，不固定预缩为 56×56。页头竖向分隔线保持 32 个设计单位高，在 56 单位页头内垂直居中，不随布局拉伸。

未绑定的座位输入页使用大标题与下方双栏说明／输入，统一称“座位 / seat”；自动聚焦输入，Enter、键盘按钮、鼠标和无障碍激活共享当前 negotiation/epoch 提交入口，空值禁用。等待确认时隐藏输入；不存在、未关联和已占用座位使用可读提示，不把内部错误码作为产品文案。诊断页左侧为固定双语问题分类和关键事实，右侧为大幅离线二维码，下方阶段条只标报告明确给出的当前阶段及最后完成阶段，不按位置推断此前阶段全部成功；超长详情可滚动，二维码及阶段栏不随之移走。Web Accounts 和 Seats 展示同一导入资料的队伍、学校和 Logo，缺图与设备离线分别显示。

Web 界面图标统一使用 `lucide-react` 的具名组件，保留状态的文字说明和无障碍名称，不维护手写 SVG 路径。导入预览中的队伍、学校、座位、映射、绑定影响及 Logo 表格在同一容器内处理横纵滚动，并固定表头；避免嵌套 overflow 容器使 sticky 失效。高度和尺寸使用 Tailwind 预定义值。

### 15.3 Desired-state Operator API

单组件Operator操作直接调用owning component； 跨组件查询及authority变更使用`DeviceControl`应用入口：

- 状态赋值使用资源方法：`PUT /provisioning-window`替换窗口状态， `PATCH /devices/{device_id}`修改Device lifecycle；
- 资源移除使用`DELETE`：解绑`/devices/{device_id}/binding`，丢弃pending import `/imports/{import_id}`；Binding UI是否开放由当前unbound与eligibility事实推导， 不增加operator-owned open policy；
- 只有实际推进workflow、epoch或一次性终态决策的操作保留 `POST .../actions/...`：Import commit 与 Enrollment approve/deny；
- 创建Session和Import preview使用collection `POST`。

Session foreground、terminate、Home reset 的单台/批量写入口统一为 `POST /api/v2/target-submissions`。旧单台 PUT session-control 和 POST terminate/reset 入口删除，原读取接口保留。这是 HTTP Breaking Change。请求包含 canonical nonnil UUID `operation_id`、`scope`（`all_enabled`、`devices` ID 列表或仅供关机的 `all_online_enabled`）和封闭 `action`：`set_foreground`（waiting/contest）、 `terminate_session`、`reset_home`、`power_off`。每次请求只包含一种动作。

集体关机也是同一 receipt/权限边界中的封闭 `power_off` action，但只能使用 `all_online_enabled` scope：Server 在处理时快照当前有 fresh Active lease 的 Enabled 设备， 并发读取Actor取得快照后才计算60秒Server-time deadline，为每台写入单调`shutdown_epoch`与该deadline。离线、Disabled、Revoked 和在 deadline 后重连的设备都不执行；同一 `operation_id` 只重放原结果。Client 将 epoch 写入 root-owned artifact 后才经固定 Helper 请求 logind `PowerOff(false)`，boot 后不重放该 epoch。 Panel 只显示 submission、latest Actual 和连接离线事实。

进入 `BEGIN IMMEDIATE` 后先查询 receipt：相同 ID/操作者/规范化请求返回原名单和原结果， 不重新筛选或执行；同 ID 不同请求或操作者拒绝。首次提交才在事务中选择当前 Enabled， 离线设备包含在内。显式 ID 列表规范化去重；不存在、非 Enabled、无效目标、epoch 耗尽等 领域拒绝逐设备返回，其他设备继续。数据库写入或最终 COMMIT 失败整批回滚。 HTTP 200 表示完整提交结果已持久化，可以包含部分或全部拒绝；从不等待 Client converge。

HTTP 方法表达资源语义，不为动词机械创建伪资源，也不把实际状态转换伪装成普通字段覆盖。`/api/v2` 根层在认证和路由处理前统一拒绝 `HEAD`。Panel API 不设置路由正文大小覆盖，JSON 和 Bytes 提取器使用 Axum 默认的 2 MiB 上限。JSON 提取失败沿用 400 错误映射，包括正文超限、格式错误和不支持的媒体类型；名单上传的 Bytes 提取超限返回 413。解析组件继续执行自己的格式、解压和解码限制；Import 内部的 XLSX 原始文件上限为 8 MiB，但不覆盖 HTTP 提取器的 2 MiB 上限。

Operator API 尚未设置统一请求处理期限。创建名单预览和提交名单时，Server 在读取正文前取得唯一的导入名额。连续 30 秒未收到新的正文数据，或正文读取总时长达到 2 分钟时，Server 停止读取并返回 408 `INVALID_REQUEST`。读取期间开始停机时返回 503 `SERVICE_UNAVAILABLE`。超时、停机或传输失败都会释放导入名额。仅取消外层请求时，已获准的任务仍受上述读取期限约束。

Operator Target提交成功后返回成功设备集合的`TargetChange`，HTTP任务通过`DeviceControl::publish`通知已有Actor。receipt重放也只触发从当前数据库重新读取，不恢复旧Target。HTTP请求取消不影响该提交与通知序列；周期刷新和重连仍为独立反熵路径。通知不在数据库事务内，也不等待终端执行。HTTP handler不直接访问组件表。

#### 批次回看

管理员通过 `GET /api/v2/target-submissions` 查询本人最近 50 次有历史摘要的提交，通过 `GET /api/v2/target-submissions/{operation_id}` 查询本人原始回执、摘要和逐机版本。其他操作者的记录与不存在的记录均返回 404。旧回执缺少摘要时按编号返回原结果、空版本列表和 null 摘要。查询只读，不触发通知或重新执行。

新提交在同一写事务中保存固定名单、服务端提交时间、动作、每台受理设备的目标版本及适用的关机期限。拒绝项只保留在回执中。前台版本从 0 开始，只有目标发生改变才递增。终止会话、重置目录、关机分别使用各自的 epoch。版本在 HTTP 中以十进制字符串传递。相同请求重放不创建新版本或批次。

回看时从同一读事务取得原始版本与当前版本。目标被覆盖时无法据此追溯旧目标是否曾经完成。目标仍有效时还需结合当前连接的实际观测，断线本身不能证明关机完成。

#### 工作站环境基准

工作站 Daemon 在每次建立控制连接时采集客户端构建版本和 Home 模板选择文件 `/usr/lib/natsume/home-templates/current/version` 的编号，并在本次连接的完整快照中复用。采样时间来自工作站。模板编号只表示镜像选择，实际挂载验证仍由 Helper 负责。可选环境字段缺失或无效时保留未知状态，不影响控制权限和换机资格。服务端仅在当前连接保留设备样本，断开或更换连接即清除。

管理员和查看员可通过 `GET /api/v2/workstation-environments` 查询基准和各设备样本。管理员通过 `PUT /api/v2/devices/{device_id}/environment-baseline` 回传确认过的客户端和模板版本。服务端校验当前连接样本完整、版本匹配且设备启用后，持久化固定基准。来源设备之后变化不会修改基准。无基准显示 no_baseline，有明确差异显示 different，未发现差异但信息不足显示 unknown，完整一致才显示 matches。

#### Waiting 赛事名称、手动公告与队伍合照

管理员和查看员可通过 `GET /api/v2/workstation-waiting` 读取全场配置。管理员通过 `PUT` 提交读取时的 `revision`、赛事名称 `contest_name`、两种语言的纯文本 `announcement_zh`、`announcement_en` 和默认关闭的全场开关 `photo_rotation_enabled`。响应还包含当前有效照片数 `photo_count` 和已分配座位的队伍数 `team_count`。名称最多 128 个 Unicode 标量，每种语言最多 500 个。服务端拒绝含控制字符的输入，写入前去掉首尾空白。读取时，服务端拒绝超长、含控制字符或带首尾空白的文本，轮播开关只接受整数 0 和 1。初始版本为 0，内容变更时版本递增。版本过期返回 409。两段公告置空撤回公告，名称可单独保留。

配置保存在 `workstation_waiting`。写事务提交后，服务端通知所有已连接工作站重新读取完整快照。三项文字均为空且轮播关闭时省略 `ServerStateSnapshot.waiting`。该字段独立于控制目标、摘要和执行计划。Daemon 只在 Waiting 快照中提供公告，内容相同时保留当前显示版本。断线清除公告，重连后采用新快照。

服务端在文字内容变化时保存公告起始时间，在发送快照前写入当前 Unix 毫秒时间。Daemon 用收包时间估算本机时差，首次连接和重连重新校准，后续忽略 30 毫秒以内的抖动。公告每 9 秒翻页，单独切换轮播开关保留公告进度。轮播以服务端 Unix 时间每 30 秒为一轮，身份页和照片页各占 15 秒，每段末尾 600 毫秒交叉淡化。只切换左侧内容，座位号、页头和公告保持位置。缺少合照时展示真实学校 Logo 及校名，两图都不可用时保留身份页。

启用轮播后，控制快照附带已绑定队伍当前有效成品的 SHA-256 摘要。导入确认或审核完成后通知在线设备刷新，待审核的补拍不替换已生效照片。Daemon 仅在需要下载时通过固定 Control CA 的同源 HTTPS 请求 `GET /api/v2/photo/waiting-preview`。设备用已登记的 ML-DSA-65 控制密钥签署独立的预览请求，签名覆盖控制会话、设备、绑定、账号和照片摘要。请求头 `Authorization: Natsume-Device <设备编号>:<十六进制签名>` 不含照片路径。服务端查找在线会话，在同一读事务内核实开关、设备状态、当前公钥、座位和成品，重建签名内容并验证。响应前再次核对会话。签名仅对同一会话和同一份展示资料有效。

服务端最多并行生成两张预览，验证原图后校正方向，最长边限制为 1440 像素，返回 JPEG 并禁止 HTTP 缓存。Daemon 将已验证尺寸的预览转成 PNG，保存在 `/var/lib/natsume-display/photos`。目录由 natsume 管理，通过访问控制列表授予 waiting 读取和遍历权限。断网保留本队展示，关闭、撤回、解绑或换队时清除旧图。下载或解码失败不阻塞工作站就绪。签名和控制私钥均不进入本地展示记录或 Agent 快照。

#### 全场事件通报

一套 Server 业务库对应一场比赛。管理员通过 `POST /api/v2/incidents` 创建事件，通过 `POST /api/v2/incidents/{incident_id}/updates` 追加进展或解决事件。管理员和查看员可通过 `GET /api/v2/incidents` 获取全场版本、启用的工作站数量、事件完整时间线和进行中事件的送达数。操作审计记录路由及事件编号。标题和正文只存入业务库的 `workstation_incidents` 和 `workstation_incident_updates`，按纯文本公开展示。

首次读取的 `revision` 为 0。每次发布都要带上编辑时读取的全场版本和新的 `status`、`message`，创建时还要提供 `title`。标题和正文须为非空单行文本，拒绝控制字符、行分隔符与段分隔符，去掉首尾空白后各自最多为 96 和 512 个 UTF-8 字节。服务端在同一写事务内核对版本和状态，追加一条带有递增版本和服务端时间的进展。成功返回 204。首次发布可选 `investigating`、`identified` 或 `monitoring`，后续可重复当前状态、跳过中间步骤、回到调查或直接标记为 `resolved`。已解决事件不可追加。同一时间最多有 4 个进行中事件。

| HTTP 状态 | 错误码 | 处理方式 |
| --- | --- | --- |
| 400 | `INVALID_INCIDENT` | 检查编号、文本、字段和初始状态 |
| 404 | `INCIDENT_NOT_FOUND` | 重新读取事件列表 |
| 409 | `INCIDENT_REVISION_CHANGED` | 保留草稿，读取其他管理员刚发布的进展，再次确认 |
| 409 | `INCIDENT_LIMIT_REACHED` | 更新已有事件，或在确实解决后释放名额 |
| 409 | `INCIDENT_RESOLVED` | 结束编辑，查看最终记录 |

事务提交后，Server 通过现有控制连接刷新所有在线工作站。支持通报的 Server 始终发送 `ServerStateSnapshot.incidents`，包含当前版本、发送时的 Unix 毫秒时间、所有进行中事件和最近 3 个已解决事件。每个事件最多附带最近 4 条进展，按版本从新到旧排列。展示数据独立于控制目标、目标摘要和资源执行计划。Daemon 校验完整通报后，通过 `ClientStateSnapshot.incident_revision` 上报已收到的版本。服务端只接受本次连接此前已下发范围内的版本。某一进行中事件的送达数为当前在线且确认版本不小于该事件最新版本的启用工作站数。断开即移除计数，重新连接后重新确认。这个数字反映工作站收到了数据，无法判断选手是否阅读。

Daemon 在系统总线服务 `org.natsume.Device1` 上提供对象 `/org/natsume/SystemStatus1`。比赛用户 `teams` 仅可调用该服务的 `org.natsume.SystemStatus1.GetStatus` 方法，返回一个签名为 `(bsa(ssa(xssx)))` 的结构体，依次包含在线标志、汇总状态和事件列表。事件包含编号、标题和进展，每条进展包含版本、状态、正文与时间。无参数信号 `StatusChanged` 提示扩展重新读取。比赛用户没有 Agent 租约或控制权限。

扩展首次读取只同步显示，连续在线时按事件编号和进展版本发送一次静音通知。重连时，每个进行中的事件只提示最新进展。仅当汇总状态为 `resolved` 且离线前已跟踪最后解决的事件时，才补发该事件的恢复通知。最后解决的事件以全场版本号为准。其他解决记录仍可在菜单中查看。

多个事件同时进行时，汇总状态依次优先选用 `identified`、`investigating`、`monitoring`。最后一个事件解决后显示 `resolved` 三分钟，之后自动恢复 `operational`。Daemon 用服务端时间计算剩余时间，再按单调时钟到期。断线、缺少通报字段或数据无效时展示 `unavailable`，保留内存中上次可用的历史。Waiting 在原公告区域显示进行中事件的最新进展或最后一条恢复提示，沿用 9 秒翻页周期。到期后恢复原公告和翻页起点，断线时隐藏通报。事件不改变照片轮播、学校标志或座位信息。

#### 物理布局和设备分组

管理员和查看员可通过 `GET /api/v2/workstation-layout` 读取区域、座位坐标和设备分组。管理员通过 `PUT` 完整替换，成功返回 204。初始为三个空数组。服务端在同一写事务中核对已有座位、设备及布局约束，将通过校验的配置保存到 `workstation_layout`。区域名和组名各自唯一。行列从 1 开始，同一座位只能放置一次，同一格位只能放一个座位。设备可跨组，同组内不得重复。布局独立于绑定关系和设备控制。

#### 赛事技术报告

管理员通过 `GET /api/v2/workstation-report?from=…&to=…` 查询包含两端的 Unix 毫秒区间。服务端固定日志读取上界并分页扫描，返回可读设备事件的最早和最晚时间、日志健康状态、时区和缺失原因。`journal` 返回当前进程的写入状态和本次启动以来的丢弃计数。服务端按日志编号读取已保存的暂停、恢复和丢弃标记。暂停区间从暂停时开始，恢复时结束。丢弃区间从 `since` 延续到丢弃标记的发生时间。暂停区间或 `device`、`journal` 类事件的丢弃区间与查询区间相交时，`missing` 包含 `journal_loss_or_unavailable`。设备按断连事件计数。Home 从 Resetting 转为 Steady 才计一次重置确认，转为 RecoveryRequired 计一次失败。快速重置可能在一次执行中完成，未上报中间状态时无法从日志计入确认次数。设备缺少事件时标记 `observed=false`。

换机事务在 `workstation_replacements` 中保存服务端时间。旧记录缺少时间时仅返回全库缺失数量。批次按提交时间筛选，缺少持久化完成时间时 `completed_at_unix_ms` 为 null。日志不可用返回 503。

### 15.4 Panel状态

Panel展示：

- Server authority/intent；
- current concrete target；
- latest Actual和receive-time；
- typed convergence/drift；
- Enrollment/Binding evaluation；
- 独立journal中的设备连接历史、事件流和日志健康状态；

Panel query可以显式汇总组件read model，缺失fresh state时显示未知。

`GET /api/v2/devices` 支持可选查询参数 `state=enabled|disabled|revoked|non_revoked|all`。 `non_revoked` 包含 Enabled/Disabled；省略参数等同 `all`，保留原 API 读取范围。非法参数返回 HTTP 400。筛选在 Device SQL 查询中完成，随后只为匹配设备组装状态；不删除撤销记录， 不改变控制密钥和生命周期语义。空集合直接返回，非空集合沿用固定次数的资源批量读取。 Web 显式请求 `non_revoked`，两页都提供生命周期筛选，筛选值进入查询缓存键；撤销或禁用后 通过设备查询前缀失效刷新所有筛选缓存，旧筛选响应不能覆盖当前视图。筛选器在空结果时仍可用。 Targets 的全部 Enabled 操作独立于列表筛选：当列表只看 Disabled/Revoked 时，另取 Enabled 列表用于预估范围；即使当前列表为空，批量操作仍覆盖 Server 当前全部 Enabled。


Devices 和 Targets 默认列出 Enabled/Disabled Device，以当前 Binding 的座位号定位，支持排序和搜索。Targets 分别展示 Session／Home convergence、foreground Target 和 Actual。单台操作通过该行详情进入； 全部操作的名单由 Server 写事务确定（包括离线设备），Web 确认框数量为预估，搜索不缩小 范围。单台也是同一接口的一个显式 Device ID，且必须 Enabled。

Devices 统一承载设备状态和 Binding 管理，不再提供独立 Bindings 导航；旧 `/bindings` 页面地址 重定向到 `/devices`。已绑定设备行向 admin 提供带座位号的解绑确认，viewer 不提供 mutation 控件。解绑仍调用现有 `DELETE /devices/{device_id}/binding`，成功后同时失效设备和绑定查询缓存； 离线或禁用设备的持久 Binding 仍可查看和解绑，不将解绑混同于禁用或撤销。Binding API 保留， Seats 页面继续用它查询座位占用。admin 的 Actions 每行固定保留 Unbind、Enable/Disable、Revoke 三个等宽按钮；无当前绑定或绑定未知时禁用 Unbind，已撤销时禁用生命周期切换和 Revoke，不删除 不可用按钮以保持对齐。viewer 仍不显示操作列。

Devices 将搜索与筛选分开，Lifecycle、Connection 和 Binding 分别使用独立多选下拉，按钮显示 当前选择或 All/None；多选后菜单保持打开，支持键盘操作，空结果和全不选时仍可调整条件。 Connection 独立于生命周期，提供 Online（`active`）、Connected, awaiting fresh state （`awaiting_fresh_state`）和 Offline（`offline`），默认全部选中；未收到新状态的连接不算 Online。 Binding 提供 Bound、Unbound 和 Unknown，默认全部选中，依据当前 Binding Target 区分；Target 缺失是 Unknown，不当作 Unbound，也不采用旧 Actual 中的绑定。 同组选择取并集，连接、绑定、生命周期和搜索之间取交集；搜索忽略首尾空白和大小写，匹配当前 Binding Target 的座位号、完整 Device ID 或硬件 ID，不使用旧 Actual 中的座位号。连接、绑定和 搜索在当前生命周期查询结果上本地筛选，轮询后重新应用，不修改共享查询缓存或额外发起列表 请求。工具栏显示匹配数与当前生命周期范围总数；Reset filters 恢复默认生命周期、全部连接、 全部绑定状态和空搜索。这些列表筛选不影响 Emergency 导出范围。

Devices在行内详情展示双方IP和记录时间，支持复制；离线设备明确标为最近记录。 双方地址均存在且不一致时，在现有Device单元格的标识右侧显示琥珀色警告图标；悬停或聚焦 说明差异，点击展开该行详情，不新增IP列，也不覆盖连接状态的图标或行背景。 Devices 标题右侧提供紧凑的 Emergency 工具入口，与刷新状态并列；点击后展开含 IP 统计、 范围说明和导出操作的小面板，默认不占筛选区或表格区高度，支持键盘、Escape 和外部点击关闭。 导出结果在面板内显示，不因选择导出操作立即关闭。导出独立读取完整 Enabled/Disabled 名单，包含 离线设备，排除Revoked，不受页面筛选和搜索影响；使用持久化的Server观测IP，去重、固定排序， 生成UTF-8纯文本，每行一个IP，无表头。展示唯一IP、离线、差异和缺失记录数量；缺失地址跳过， 读取失败不生成文件，无地址时明确提示。双方IP不一致仅提示，不把两个地址同时加入批量操作名单。

Web 每个页面/浏览器 tab 只允许一个未确认提交；请求发送前按 Operator 身份在 sessionStorage 保存原 operation ID 和完整非秘密请求。刷新后先确认登录身份再恢复，旧 scope 的回调不能 清除新 scope 的请求。存储失败不发送；网络/5xx 等结果不明时保留原请求，提供同 ID 手动重试， 不自动重试。收到明确结果即可发起下一次操作，不等待设备收敛；期间仍可浏览和切换设备。 “仅重试失败设备”创建新 ID，只包含上次明确拒绝的设备，并重新检查 Enabled 资格。 提交结果与 Target/Actual/convergence 分别展示，确认后的结果可按操作编号回看。已有请求失败、轮询失败和陈旧状态均明确展示。

`DeviceActor`只在ClientState入口完成一次完整Actual校验并保留typed observation， 不缓存target或convergence。`DeviceControl`读取各组件当前durable target与内部Registry返回的 current-lease observation，通过`device_control/convergence`的共享纯builder即时比较。 该模块只定义transport-neutral observation、查询模型与比较规则，不引用HTTP、Serde或Specta； `convergence`及其资源子模块保持私有，仅由`device_control`根模块显式重导出HTTP需要的 查询结果类型和枚举；HTTP不依赖内部模块路径，observation与比较函数不对外导出。 HTTP的`convergence.rs`及资源子文件拥有原DTO、字段表示和schema，纯`From`转换不查询、 校验或重新计算convergence，也不引入秘密材料。HTTP handler只处理请求、错误映射和序列化。单Device 详情保留直接读取路径；Device collection先筛选Device，再为匹配集合执行固定批量读取：Device、Gateway、 Runtime Config、Session Control和Home各一条查询，Binding以negotiation和bound public context两条查询完成，并在内存中按`device_id`组装。Registry只在一次短锁内复制已有handle， 释放锁后并发查询Actor；从未连接的Device直接视为offline，不为查询创建Actor。非空集合的数据库业务 查询固定为七条，Actor查询和内存计算仍随Device数量线性增长。离线Device、进程重启后尚未创建 Actor的Device以及周期刷新前尚未收到新Target的Device仍以数据库当前target为准。该Panel投影不是 跨组件事务快照；不增加跨组件缓存、持久化read model或通用batch abstraction。

#### 连接历史与事件页

Devices表增加`Last seen`与`Drops (24h)`，概要每10秒刷新。当前有lease（包括等待首个fresh state）时Last seen为Now；离线时取保留历史中最后连接／断开的较晚时间，无记录为Not recorded、概要不可用为Unknown。Drops统计最近24小时内已记录的断开，不是journal丢弃计数；至少3次标为flapping，Flapping tile可筛选当前生命周期列表内的设备。计数来自有损、可裁剪历史，不能当作完整断网次数。

设备Sheet以State／Timeline标签切换；Timeline默认24h，可选1h／6h／24h／7d，每10秒刷新服务端重建结果。区分进行中、已断开和终点未知，显示断开原因、座位提交快照、窗口截断、时钟回拨导致的时长不精确及保留／丢弃／暂停／不可读缺口，不由浏览器推定在线。刷新失败保留上次结果并提示；重建契约见§15.1.7。

`/events`位于Contest floor导航，默认Device类，过滤器写入URL：类别预设、Any time／15 min／1 hour／Today／Custom、Device ID或seat prefix、kind、severity；admin另可按Operator筛选，并查看Audit／Auth／Journal／All预设。viewer只提供Device，服务端仍独立执行受限过滤403检查（§15.1.7）。事件按ID倒序，以Load older翻旧页；非Custom范围每10秒用after游标追赶新事件，离开顶部时暂存并提示新事件，确认后显示，不让新行推移正在阅读的内容。Custom固定范围停止轮询；页面最多保留2000行，超出提示并可继续向旧页读取。

事件页与Timeline显示degraded／paused／本次Server启动以来丢弃计数的健康提示；事件页另显示最早保留边界。请求失败作为独立错误呈现，不把不可用历史当作空记录。时间按响应中的Server UTC offset显示，列头／时间线标出偏移；事件页首次响应前仅以浏览器偏移暂代，Server偏移为启动时快照而非浏览器时区（§15.1.7）。admin可通过普通下载链接按当前事件过滤器导出JSONL，不在浏览器累计完整导出；viewer没有导出入口，Server也要求admin。会话换代与缓存边界沿用§15.1.6。

### 15.5 Panel视觉规范

Web 视觉规范集中维护于根目录 [DESIGN.md](../DESIGN.md)，作为界面设计与样式审阅依据。

## 16. 错误与可观测性

### 16.1 错误

- 组件拥有module-local typed error；
- Rust错误统一使用Snafu；纯业务拒绝保持unit variant，查询、连接池、阻塞执行器、Vault和I/O等基础设施失败必须携带具体typed source，并通过context selector或移动source的转换保留完整错误链，不得以通用失败variant丢弃来源；
- HTTP、Device Actor／协调器和命令入口作为报告边界，使用`snafu::Report`记录完整错误链一次；下层只传播，HTTP公开status、code和JSON不携带内部诊断；
- 错误值、Display、Debug和source均不得包含password、token、session credential、key material、Vault明文或PDF bytes；依赖错误可能保留这些值时，只保留安全的unit分类，并在转换处简短说明原因；
- 阻塞／异步任务的`JoinError`必须立即转换为安全的`TaskFailure::Cancelled/Panicked`，错误链不保留panic payload。日志bootstrap安装panic hook，只记录源码file/line及thread name，不记录payload，也不改变unwind／abort策略；
- transport adapter对本边界可达的typed failure穷举映射；
- 不建立global domain error enum；
- 不建立跨HTTP、WSS和本地IPC的全局错误码registry或共享crate；
- 业务拒绝是typed evaluation/decision，不是exception；
- malformed、unauthorized、session fence violation和不可能状态才终止协议；
- Protobuf `error_code`保持`string`，不建立全局错误enum；其wire语法固定为 `1..=64` ASCII bytes且匹配`[A-Z][A-Z0-9_]*`；
- Device Control发送方只在协议adapter中声明自己实际发送的码；接收方只校验 token语法，未知合法peer code保持opaque，只服从伴随typed state/action；
- HTTP adapter私有拥有当前API实际发出的closed code set及其status映射；精确 公开集合由HTTP adapter与实际错误响应测试约束，不进入业务组件；
- 本地IPC优先以typed enum/state表达可处理结果；只有接口确需稳定诊断标识时， 才由`local-control-api`和对应adapter共同拥有该标识；
- 同一内部失败可以在不同边界映射为不同的安全公开分类；恰好使用相同字符串 不产生共享类型、共享所有权或跨transport兼容承诺；
- Display、Debug、source text不作为公开语义。

是否驱动接收方行为是建模分界：会改变retry、授权、UI流程或业务transition的 信息必须是所属业务的typed state/action/evaluation；`error_code`只用于诊断 关联或通用展示，永不成为控制流协议。稳定公开字符串在首次发布后仍是各自边界的 兼容承诺，但新增和审查在该边界内完成。

### 16.2 Distributed tracing

诊断trace使用标准`tracing`、`tracing-opentelemetry`、OpenTelemetry SDK和OTLP trace exporter，不实现OpenTelemetry Logs signal。独立的operational event journal见§16.3；JSONL只作为日志只读导出格式，不作为另一套应用日志writer。trace是best-effort诊断数据，不参与业务正确性、授权或事务；Batch Span Processor在资源耗尽或异常退出时可能丢失span。

设置非空的标准`OTEL_EXPORTER_OTLP_ENDPOINT`或 `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`时启用OTLP/gRPC导出；未设置endpoint时只启用 stderr fmt日志，不尝试连接默认Collector。`OTEL_SDK_DISABLED=true`强制禁用导出。 Exporter的endpoint、timeout和headers继续使用OpenTelemetry标准环境变量。endpoint配置 无法建立exporter时启动失败；进程正常退出时显式shutdown provider以flush已排队span， 但shutdown/export失败只输出固定诊断，不覆盖业务命令结果。

每个HTTP请求建立`otel.kind=server`根Span，记录method、matched route、status和success/client-error/server-error结果；只把5xx标记为OpenTelemetry error。入口从W3C `traceparent`提取父上下文，trace ID、span ID和父子关系均由OpenTelemetry生成。认证成功后可向当前Span补充不含secret的actor ID，HTTP header和错误体不增加自定义correlation ID。journal的request／operation ID属于显式typed关联事实，trace ID只从有效request span捕获一次再显式传参（§10.6、§15.1.2），不充当业务authority。CLI命令建立internal根Span。

async调用依靠tracing instrumentation传播；进入`spawn_blocking`时共享数据库边界显式 捕获subscriber和当前Span。每个Diesel连接通过官方`Instrumentation`接口为query建立 `otel.kind=client`子Span，只记录SQLite类型和成功/失败，不读取或记录SQL文本、bind参数、 数据库URL、错误正文或其他secret。

### 16.3 日志和metrics

`tracing`／OTLP回答运行诊断、延迟和错误链；operational event journal回答保留范围内“发生过什么”，写入独立SQLite，供Panel、时间线和JSONL读取。二者都best effort，journal不是事务证据或控制输入。事件类别固定：

| 类别 | 事实与边界 |
|---|---|
| `device` | 准入、lease、断开、收敛重试、Actual封闭状态变化、review、lifecycle、binding与target提交；不存完整Input／Actual |
| `audit` | Operator API及其公开认证流程的mutation请求结果，包括拒绝和失败；不覆盖机器Client／Source路由，GET不记请求事件 |
| `auth` | OperatorComponent提交后的登录成功、logout、改密、重置签发／消费、邀请注册；AuthFailed只记录登录尝试，不记录普通session校验失败 |
| `journal` | ServerStarted／ServerStopping、JournalDropped／JournalPaused／JournalResumed等自身生命周期与缺口标记 |

事件载荷为普通struct，显式实现sealed `JournalEvent`；`DetailsWriter::field<T: JournalField>`是唯一details写入入口，顶层Event以穷举match分发。sealed白名单限typed ID、受限SeatCode／静态错误码与cause、IP、实际使用的整数／bool、封闭枚举及其Option／有界Vec；不允许任意String、`&str`、bytes或`serde_json::Value`作为事件字段。包装构造器按值来源命名，details带kind与版本v且编码后不超过2 KiB。trybuild覆盖String、Value字段及外部实现sealed trait不能编译；类型白名单不证明任意值都无秘密，仍须审查出处。解码坏行只返回Unreadable，精确目录及编码权威见§1。

生产者通过显式注入的`Journal`同步`try_send`到8192容量队列；emit只捕获墙钟和typed事件，不做I/O、await、序列化或DB读取。队列满、关闭、degraded或paused造成的丢失按类别计数；每次状态转换至多尝试发出一次，不保证恰好一次持久化。单writer每批最多256条，序列化并写库；transient写失败在首次尝试后按50／100／200毫秒退避重试3次，耗尽后丢弃该批。事件序列化失败或最终写入失败时，每条失败事件都计入全局和所属类别的`write_failed`，同时计入该类别的`dropped`。writer直接写入的日志健康事件按同一规则计数，不计入`queued`。积压清空后writer直接尽力写JournalDropped，包含分类、数量和最早已知丢失事件的发生时间；失败批次按类别取最早发生时间，较早的失败可向前修正此前队列满的丢失起点。计数属于本次boot，进程重启不恢复内存计数；读侧仍可见保留的缺口标记。

保留天数、行数、DB＋WAL＋SHM预算、可用空间下限、degraded重开及paused恢复均由writer独立负责（§12.8），不让日志失败改变业务响应。JournalComponent启动writer后投递ServerStarted；正常关闭先静默生产者、终止lease和后台任务，再ServerStopping→closed→排空→join，精确顺序见§11.1。flush默认最多10秒，超时将剩余queued计为丢失、记录tracing，并额外最多250毫秒尽力写`ServerStopping.lost_on_flush`；停写、锁库或异常退出时终止标记也可能缺失，不承诺保存所有关闭事件。

事件提交归属与上下文见§10.6，认证和审计边界见§15.1.2，会话隔离见§15.1.6，只读权限／缺口语义见§15.1.7，模块边界见§17.2。Panel健康提示见§15.4；管理员status提供队列估计、分类计数、暂停原因、末次错误、文件字节数和可用空间，不增加独立metrics服务或高基数秘密label。

诊断日志／metrics允许：

- 当前边界已审查的error code；
- component kind；
- opaque ID；
- 计数、延迟、连接状态。

日志、trace、metrics和journal均禁止：

- 密码、token、session credential、key material；
- CSR/leaf/chain正文；
- 完整HWID；
- 尝试登录名；
- 本地path；
- username+credential组合；
- peer free text；
- 高基数secret-derived label。

### 16.4 工位控制事件

Server、Daemon、Helper 和 Waiting Agent 通过 INFO tracing 事件记录本地执行结果与耗时。完成事件在对应副作用的结果已知后记录，接收和状态变化事件记录所属边界已接受的事实；日志不改变执行顺序、deadline、重试或授权。没有实际工作或状态变化的周期检查、幂等返回及重复帧确认保持静默。事件字段不携带凭据、账号名、Home 路径、文件名或配置内容。

Server 与 Daemon 使用 protocol crate 的同一 `target_digest` 函数关联目标：逐字段构造 `ConcreteTargetState` 投影，将 `binding_access.bound.password` 设为 `None`，保留其余字段的值和 presence，构造时不复制密码；对投影的 `prost` 编码计算 SHA-256，取前 8 bytes 编成 16 位小写十六进制摘要。摘要只用于诊断关联，业务目标比较沿用原有规则。

Server 的 `actual received` 在 Actual 通过校验、组件处理成功且新目标成功入队后记录，包含 `device_id`、`target_digest`、`session_foreground`、`session_state`、`waiting_ready`、`contest_ready`、`completed_terminate_epoch`、`completed_reset_epoch`、`home_state`、`changed` 和 `reconcile_us`；可选值缺失时省略字段。`target_digest` 使用共享函数计算，取 Server 接纳该 Actual 时同轮解析出的目标；并发换目标时，字段随接纳时的 Server 目标变化。

Daemon 在执行尝试实际启动时分配从 1 递增的本地 `plan` 编号，重试分配新编号。计数器跨控制连接重连保留，进程重启后重新开始；关联时同时使用进程实例信息。编号不进入协议，也不改变目标合并或调度决定。

## 17. Crate、模块与依赖

### 17.1 Workspace

继续使用一个 Cargo workspace 和一个 `Cargo.lock`。全部 Rust 包进入 `crates/`， 目录名与 Cargo `package.name` 一致，使用 `natsume-` 前缀和小写连字符； 同领域多包采用 `natsume-<领域>-<职责>`，单一入口／领域库不强加无意义后缀。

目标包布局：

```text
crates/natsume-server/
crates/natsume-workstation-daemon/
crates/natsume-workstation-helper/
crates/natsume-workstation-agent/
crates/natsume-workstation-protocol/
crates/natsume-workstation-ipc/
crates/natsume-print-client/
crates/natsume-print-domjudge/
crates/natsume-print-protocol/   # Print Source / Client 与 Server 共享的跨进程 HTTP wire 契约
crates/natsume-photo-client/
crates/natsume-photo-protocol/   # 首次授权初始化的双端 HTTP 数据契约
crates/natsume-contest-domain/    # 实际多生产消费者需要时提取
crates/natsume-photo-package/     # 成果包契约随双端实现提取，不预建空包
```

`web/` 保持独立前端，打包按交付对象组织；Tauri 若入选，其 Rust 包也遵守本布局。

目录／Cargo 命名迁移与业务重构分别审阅，更新 workspace、依赖、生成工具、CI、 架构检查、打包与文档路径。显式保持现有安装 binary、systemd 与 D-Bus 名称， 必要时用 `[[bin]]` 固定目标名；不修改 Device wire、密码 profile 或既有部署语义。 XLSX／密码输入归 Server Import 内部，校徽文件与图像处理归 Server Contest 内部，不建立独立 roster 公共库或离线校徽预检工具。

`natsume-contest-domain` 只承载共同需要的稳定身份、非秘密基础资料和纯值约束， 不含 DB、网络、文件系统、GUI、输入格式或业务编排，不创建第二套队伍身份。 `natsume-photo-package` 只承载专用成果格式与签名／完整性契约，不接管名单、来源授权和审批。 域类型共享不共享 authority，也不把所有领域状态机、DTO 或错误码塞进全局 core。

`natsume-photo-protocol` 承载当前 Server 和 Photo Client 都消费的首次初始化 HTTP 请求、响应、快照关系校验和协议值类型，不承载未来的照片成果包。`PhotoTeam` 是既有 Contest account/team 事实的七字段传输投影，沿用 `account_id`，不生成或维护另一套队伍身份；将来其他领域确实需要共同的身份约束时，再按上面的条件提取 `natsume-contest-domain`。本 PR 尚未发布的版本 1 契约允许双端同步修改；发布后的版本变更必须显式协调，不能通过手动重复校验掩盖漂移。

`natsume-print-protocol` 承载 Server、`natsume-print-domjudge`（Source）和 `natsume-print-client`（Print Client）共享的跨进程 HTTP wire 契约（请求/响应 DTO、`/api/v2/print/...` 路径常量、规范 UUIDv7/SHA-256 校验、可空字段 `required_option` 约束及 `i64`/`u32` Job ID 显式转换），保持纯平台无关，通过可选 `typescript` feature 供 Server 导出 Web 类型；仅 Operator 管理页使用的 DTO 留在 `natsume-server` 内部，不承载数据库、HTTP 框架、Windows 队列或本地持久化状态逻辑。

共享 crate准入条件：

1. 至少两个production consumer；
2. contract稳定；
3. 不含任一consumer的DB/framework/orchestration；
4. 依赖无环；
5. 独立crate确实保护边界。

禁止以整洁为由新增 `common`、`utils`、`core`、`shared-models` 或 `helpers`。 `integration-tests`也不预建空crate；第一个无法由组件、协议、IPC或package probe拥有的真实跨进程/持久化/fault-injection场景出现时再创建。

### 17.2 Server目标目录

新模块继续使用 `parent.rs + parent/child.rs`，不使用 `mod.rs`：

```text
crates/natsume-server/diesel/
  business/
    diesel.toml
    migrations/
    schema.rs
    sqlite-integer-to-bigint.patch
  journal/
    diesel.toml
    migrations/
    schema.rs
    sqlite-integer-to-bigint.patch
crates/natsume-server/src/
  main.rs
  commands.rs
  config.rs
  logging.rs
  background.rs
  lifecycle.rs
  task.rs
  feature.rs
  feature/
    contest.rs
    device.rs
    import.rs
    journal.rs
    operator.rs
    photo.rs
    print.rs
    provisioning.rs
  server_runtime.rs
  journal.rs
  journal/
    event.rs
    event/
      contract.rs
      types.rs
      payload.rs
    budget.rs
    writer.rs
    db.rs
    db/read.rs
    read.rs
  component.rs
  component/
    operator.rs
    operator/db.rs
    contest.rs
    contest/db.rs
    import.rs
    import/db.rs
    provisioning.rs
    device.rs
    device/authority.rs
    device/db.rs
    device/db/control_keys.rs
    device/db/devices.rs
    device/enrollment.rs
    device/lifecycle.rs
    device/types.rs
    gateway.rs
    gateway/db.rs
    gateway/issuer.rs
    binding.rs
    binding/db.rs
    runtime.rs
    runtime/db.rs
    session.rs
    session/db.rs
    home.rs
    home/db.rs
    power.rs
    power/db.rs
    print.rs
    print/db.rs
    print/db/execution.rs
    print/db/printers.rs
    print/pairing.rs
    print/execution.rs
    print/expiry.rs
    print/pdf.rs
    print/storage.rs
    target_submission.rs
    target_submission/db.rs
  journal_query.rs
  journal_query/
    dto.rs
    timeline.rs
    export.rs
  device_control.rs
  device_control/
    actor.rs
    admission.rs
    application.rs
    change.rs
    state.rs
    convergence.rs
    convergence/
      gateway.rs
      binding.rs
      runtime.rs
      session.rs
      home.rs
  http.rs
  http/middleware.rs
  http/middleware/
    audit.rs
    audit/
      route.rs
    authentication.rs
    completion.rs
    request_context.rs
  http/handler.rs
  http/handler/
    health.rs
    session.rs
    operator.rs
    contest.rs
    device.rs
    enrollment.rs
    import.rs
    provisioning.rs
    target_submission.rs
    journal.rs
    journal/query.rs
    print.rs
    print/execution.rs
    print/printers.rs
    device_control.rs
    device/convergence.rs
    device/convergence/
      gateway.rs
      binding.rs
      runtime.rs
      session.rs
      home.rs
  db.rs
  vault.rs
  tls.rs
```

`http.rs`集中组装Public、Operator、Print Source、Print Client四个principal group；handler只贡献各组路由，认证在受保护组构造时统一施加。`http/middleware/completion.rs`保护所有API mutation运行至完成；内层`audit.rs`仅为Operator API及公开认证流程保存typed请求上下文并在完成时发出一次`OperatorRequest`，`audit/route.rs`维护封闭路由分类和typed路径target解析。TLS入口在`tls.rs`，Origin CA加载与签发在`component/gateway/issuer.rs`。

`db.rs`提供连接和事务，并统一从 SQLite 读取当前时间。组件在查询中使用 `current_time_unix_ms_expr()`，单独读取 Unix 毫秒时间戳时调用 `Transaction::current_time_unix_ms()`。`crates/natsume-server/diesel/business/schema.rs` 是由业务 migration 生成、通过 `crate::diesel_schema`引用的独立类型入口；`diesel/journal/schema.rs` 由日志库 migration 生成，通过 `crate::journal_schema`引用。`sqlite-integer-to-bigint.patch`只表达 SQLite STRICT `INTEGER`到Diesel `BigInt`的类型映射差异。业务SQL进入owning component的私有`db.rs`。组件父文件先容纳types/rules/implementation；只有实际 变大后才拆`types.rs`或`resolve.rs`。

Contest的三个只读查询只占`contest.rs`与`contest/db.rs`，不按每个查询拆子模块； Facts用具名字段交给HTTP转换。Gateway/Binding的原始持久化row字段只在owning component内 可见，领域转换继续验证；不为直接字段读写增加无校验constructor/getter。 普通HTTP JSON响应使用Axum `Json`，不维护重复的手工序列化response wrapper。

### 17.3 Client目标目录

```text
crates/natsume-workstation-daemon/src/
  control.rs
  control/
    connection.rs
    enrollment.rs
  reconcile.rs
  reconcile/
    gateway.rs
    binding.rs
    runtime.rs
    session.rs
    home.rs
```

Helper和Agent保留各自capability/UI边界，不复制Server组件。

## 18. 部署与运行边界

- Server与Client使用原生Deb package；
- 安装期不下载runtime；
- postinstall不生成CA、Server leaf、vault key或Operator；
- Server `bootstrap`创建/迁移完整数据库 schema、显式生成缺失的vault master key，并在同一事务中创建first admin和初始化Runtime Config；重复执行不修改业务数据；比赛数据和设备数据由后续导入、注册产生；
- Server `serve`只读取已存在secret，缺失即失败；
- Client package 安装固定 Caddy binary，以及官方 GNOME Kiosk Script 用户服务的 Agent drop-in；不保留第二个 XDG 启动入口；
- Server 与 Client package 均只附带文档配置示例，不包含部署配置或 CA；部署方生成完整 `/etc/natsume-server/config.toml` 与 `/etc/natsume/config.toml`，各自通过 TOML section 保存运行与站点参数，并提供两份公共根证书。Client 配置与 CA 由 autoinstall 在目标系统中落地，首次启动前完成匹配与完整性检查；包脚本不生成或改写配置，CA 私钥不进入 Deb 包或 Client 镜像；
- Control Endpoint由安装配置确定，赛事期间不轮换；
- Runtime Config只远程下发DOMjudge origin；
- 工作站目标基线是 Ubuntu Client 镜像、官方 GDM/GNOME + 原生 Wayland，固定 waiting/contest 两个独立会话；禁止嵌套桌面和图形组件 patch；
- GDM 自动登录 waiting；contest 由固定 API 入口预备和重建，不以 timed login 驱动业务；自动登录不得反复抢占后续greeter，镜像项目负责每次 GDM 启动时的初始化配置，Daemon 不在运行时改写该配置；
- waiting 使用官方 GNOME Kiosk 和独立 dconf profile，不启动比赛桌面的 GNOME Shell/ArcMenu；contest 保持完整 GNOME 和独立配置并关闭自动锁屏。未绑定的等待界面可使用随包静态图；已绑定展示队伍、学校和 Logo，断线保留缓存并显示离线标识；
- `environment.d`、PAM、Kiosk session/用户服务、dconf、Wayland 及 Home 恢复依赖随镜像交付；Home 维护不停止全局 GDM；
- 本期按当前 schema、Home 窗口格式和 waiting/teams 账号全新部署，不提供重构前版本的迁移或兼容路径。当前系统维护须按[运行环境要求](client-environment.zh-CN.md#维护要求)完成控制连接退出、状态备份和整套恢复验证；
- 镜像拥有具名 PAM 入口及 `other` fallback 的受管账号限制；删除 Client 的固定服务文件后仍不能回退到普通密码登录。缺失 PAM 服务或阶段必须仍拒绝受管登录；发行版接入由镜像项目负责，边界见[运行环境要求](client-environment.zh-CN.md#账号与登录边界)；
- Server目标是单Ubuntu Server节点；
- 确切OS point release、kernel和package evidence由部署测试记录，不写入业务状态机；
- 更换Client镜像必须重新验证identity、Session、Home、IME、Caddy和package lifecycle；
- 备份必须同时覆盖SQLite、vault master key、Origin CA和Server TLS材料；主密钥丢失等同vault不可恢复；
- rollback按整个flag-day release和数据库备份进行，不允许只降级一端。

## 19. 验证策略

### 19.1 组件测试

每个State Component必须具备：

- 纯Resolve决策矩阵；
- Input/Actual semantic正反例；
- SQLite真实transaction测试；
- exact replay幂等测试；
- transition commit前后crash cut；
- stale ID/epoch零authority写入；
- secret redaction测试。

可观测性基础设施另行覆盖：HTTP success/4xx/5xx根Span字段、actor late record、W3C父上下文、跨async与`spawn_blocking`传播、无SQL/bind secret以及provider graceful shutdown。HTTP契约测试必须证明response header和错误体不增加自定义correlation ID；journal DTO中的typed request／operation关联列按§15.1.7验证。

Journal另覆盖封闭字段trybuild、全事件往返／版本／大小限制、坏行不回显、双库migration与重开兼容；不可写／锁库／队列满／预算停写均不阻塞业务，恢复与flush超时损失可观测。设备竞态断言每session至多一个终止事件及原因优先级；审计覆盖取消、401／403／400、panic和有效trace传递，AuthFailed只在登录尝试发出。读API覆盖权限、游标／页上限、真实Diesel查询索引、时间线未知／缺口／回拨、导出high-water及期间裁剪；秘密canary检查存储、WAL和HTTP／导出。Web单测与浏览器验收覆盖viewer限制、健康提示、时间线、flapping、轮询不跳动及导出入口。

不为数据库组件建立Repository mock。使用临时SQLite和真实constraint。

### 19.2 Actor与WSS测试

必须覆盖：

- challenge/proof唯一窗口；
- Enrollment pending/approve/deny的连接期清理；
- activation前断联重新审核，以及activation后按current key重放authority；
- Activated/Ready/SessionReady各丢包点；
- 新lease替换旧lease；
- 旧socket晚到frame；
- 首ClientState barrier；
- 完整snapshot校验先于任何写入；
- 组件partial ingest后crash与重放；
- mailbox饱和下的Dirty合并和周期恢复；
- 周期重复Target不重启plan，Actual漂移后的相同Target仍重新收敛；
- Active exact-session heartbeat续期、错误heartbeat和Client silence deadline；
- outbound背压；
- Server restart全部lease失效；
- `error_code`语法边界与未知合法token保持opaque；
- frame上限和非法envelope关闭连接。

### 19.3 资源故障测试

Gateway：

- CSR持久化、same/different replay；
- 签名与DB commit各cut；
- grant replay不重签；
- key丢失、expiry、leaf mismatch和Apply failure统一replacement；
- Caddy实际loaded leaf hash；
- 无Binding时数据面BLOCKED。

Binding：

- submission epoch；
- Seat不存在、mapping缺失、occupancy冲突；
- reject evaluation；
- accept transaction；
- Unbind新negotiation；
- context/password一致性；
- partial local artifact FAILED。

Runtime/Session/Home：

- invalid origin；
- 配置切换失败BLOCKED；
- waiting/contest 各一个原生会话，普通前台切换只改变实际前台，双方 PID/session/Home generation 不变；
- 业务切换不调用桌面 Lock/Unlock，不能只凭 LockedHint 或 API 返回报告成功；
- 纯黑占位、可选本地单图缺失回退、全屏首帧和失联保留占位；
- reset 只重建 contest，PAM 检查后且 logind 注册前的竞态、各阶段崩溃恢复、Home 失败时 waiting 仍可用；
- waiting 应用 scope 的精确身份、后台 lease 与禁止 Binding 输入、replacement 撤销旧 lease；
- terminate不retarget；
- Home epoch可重入与completion durability。

### 19.4 架构约束测试

架构约束的验证目标：

- HTTP/WSS不直接执行业务SQL；
- 一个业务表只有一个mutation owner；
- 组件不调用其他组件private DB；
- 协议crate不依赖Server/Client framework；
- Device Control 无 Command/Bundle/Token/Observed 旧 symbol；
- 无通用resource payload/table；
- 无secret Debug/serde/log；
- migration与Diesel schema clean diff；
- Proto descriptor与golden clean diff；
- Specta生成的Web TypeScript类型clean diff；
- workspace不存在全局error-code crate，业务组件不依赖transport公开码。

### 19.5 常用验收命令

仓库根目录的 `cargo xtask` 是本地和持续集成共用的构建入口。先运行 `cargo xtask prepare` 下载依赖、工具与资产，再运行 `check`、`test`、`build` 或 `package`。可选目标为 `rust`、`shared`、`web`、`server`、`client`、`print-domjudge`、`photo-client` 和 `print-client`。各安装包在交付平台上原生构建和打包。Web 依赖由 pnpm 安装在 `web/node_modules`，配置和锁文件位于 `web/`。包安装和登录脚本使用 POSIX sh。

准备阶段按目标记录输入指纹。失败时返回非零状态，保留子命令输出并报告命令、工作目录和退出码，清除本次目标的就绪标记。Rust 依赖解析失败时，按提示核对工作区、镜像和网络，保留锁定的版本。解决问题后重新运行同一条准备命令。检查、测试、构建和打包使用准备好的输入，调用 Cargo 时启用离线模式。

```bash
cargo xtask prepare rust web
cargo fmt --all --check
cargo xtask check rust
cargo xtask test rust
cargo xtask schema
cargo xtask api --check
```

[`xtask/src/targets.rs`](../xtask/src/targets.rs) 分别声明交付平台、Rust 检查平台、crate、可执行文件和打包格式。Linux 默认选择 Rust、Web 和三个 Linux 包。Windows 默认只选择两个 Windows 包。显式运行 `cargo xtask check rust` 和 `cargo xtask test rust` 时，Windows 检查整个工作区，包括 Linux 专用程序在其他系统上的失败入口。Linux 检查所有声明支持 Linux 的 crate，覆盖 Windows 客户端的共享逻辑。

默认预提交钩子按变更路径选择检查。Rust 文件触发格式检查，`cargo xtask check --changed` 根据文件路径选择受影响的 crate。修改 `xtask/` 时检查 `xtask`，修改根目录的 Cargo 清单、锁文件、工具链或 `.cargo/` 配置时检查整个工作区。运行 `prek run --all-files --hook-stage manual` 可执行工作区 Clippy、Rust 测试和 Web 测试。

CI 在 Ubuntu 和 Windows 上分别运行 Rust 工作区格式检查、Clippy 和测试。xtask 测试覆盖构建编排、交付矩阵和 Windows 便携包目录。Linux 另行运行依赖策略审计，并使用 `.deno-version` 指定的 Deno 检查和测试 `bench/`。独立的 Web 任务负责静态检查、单元测试和浏览器测试。

公共检查和 Web 任务全部成功后，CI 才启动 `strategy.matrix.include` 声明的原生交付矩阵。Server、工位 Client 和 DOMjudge 接入包在 Ubuntu 构建和打包，摄影客户端与打印客户端在 Windows 构建和打包。Server 任务还要核对生成的 TypeScript 类型和数据库结构，并构建 Web 生产资源。矩阵项失败时，CI 取消同一矩阵内尚未完成的任务。

ZIP 只包含声明的程序、公开说明、项目许可、版本元数据和校验和，打包后解压并逐文件核对；不带配置、凭据或业务记录，不安装驱动、证书或运行库。标签发布沿用全部 CI 门禁，核对预期 Debian 和 Windows 产物后生成统一校验和；Debian 预发布版本转换与 Windows SemVer 标签分开处理。

组合 Action 先安装 Rust 工具链，再按需运行 `cargo xtask native-deps` 安装 Ubuntu 系统依赖。Server 和 Web 任务还会安装 Node.js 与 pnpm。每个选定的目标都执行 `cargo xtask prepare`。标签校验和发布任务直接运行 `cargo xtask release version` 和 `cargo xtask release publish packages`。

只有公共 Rust 检查和模块构建启用 Rust 依赖编译缓存。缓存按系统、模块、运行环境、工具链和原生输入区分，编译目录为 `target/cargo`，就绪标记保存在 `target/build/`。仅成功的 `v2` 分支推送任务写入缓存。缓存命中时仍执行准备和输入校验。CI 不持久化 Deno、pnpm 或固定资产缓存，也不缓存配置、凭据、业务记录、运行目录或最终交付包。

上述命令按平台支持矩阵选择验收范围。实现批次还必须运行 secret scan 和对应目标环境的 package／desktop／Caddy 等适用检查。

## 20. Flag-day 实施计划

以下 Work Package 按依赖顺序记录既有工位控制 flag-day 基线及历史验收，每个 WP 在列出的验收满足后结束。第 23 节的平台扩展单独实施，清库或协议改写须另行授权。

Operational event journal是该基线后的增量交付：独立存储／事件模型、writer与关闭协议、device／audit／auth埋点、JournalQuery及Panel已接入；本节历史WP不作为重写已部署业务migration的授权，当前契约见§12、§15.1.7和§16.3。

### 当前实现基线

2026-09-03 的实现基线（Server组合边界于2026-09-05修正）：

- split Proto、四平面快照、Challenge/Proof 和 Enrollment barrier 已在 `natsume-device-protocol` 中形成；
- 唯一 initial migration 和 Diesel schema 已统一到 17 张目标表，不再包含 Command、Observed、Token 或 Bundle 旧模型；
- Server 已建立纵向 `component` 结构和进程级 `ServerState`；所有业务组件持有自己的 concrete dependency，HTTP只调用component facade或显式持有依赖的`DeviceControl`； `ServerState`只负责组装，Actor/WSS不再依赖该根对象；
- Vault 在 Server 启动时加载一次并由需要它的组件持有，Provisioning gate 也不再 属于 HTTP；
- Device Component 拥有 Device/current control key 的 durable authority、连接期 Enrollment review registry 和 lifecycle，并统一编排 review claim 与 activation transaction；`device_control/admission.rs` 拥有纯 Challenge/Proof 准入与 Enrollment Ready barrier；
- Server 已实现production Device WSS、每Device Actor/Registry、lease fencing、fresh barrier、完整snapshot处理和当前在线Actual查询；
- Operator HTTP与Panel已接入Enrollment、Device lifecycle、六资源target mutation和 convergence查询，mutation在commit后按语义触发Dirty或Evict；
- Daemon 已实现单一 pinned WSS 连接循环、Gateway/Binding concrete input、 六资源 concrete reconciliation，并接通 Helper、Session Agent 与 Caddy；

### WP0：单一架构基线（已完成）

目标：

- 以本文和当前Proto作为唯一目标；
- 删除旧文档、ADR、Gate和Planning体系；
- 建立失效symbol扫描。

验收：

- 本文不引用已删除的旧文档。

### WP1：目标migration（已完成）

目标：

- 重写唯一initial migration；
- 建立组件所有权表；
- 删除Command/Observed/Token/Bundle旧schema；
- 生成Diesel schema；
- 补PK/FK/UNIQUE/index和query-plan测试；业务校验只测试Rust类型与组件事务。

验收：

- fresh database migration成功；
- `cargo xtask schema` clean；
- 旧表/列symbol为零；
- 每HWID一个non-revoked Device、每Device一个current key/credential/negotiation约束可由并发测试证明。

### WP2：Server组件骨架（已完成）

目标：

- 建立`component`纵向结构；
- 建立进程级`ServerState`组合入口；HTTP使用其组件句柄，WSS/Actor使用其中组装的设备协调器；
- 让Operator、Contest、Import、Provisioning持有自己的concrete dependency；
- Vault在启动时加载一次，Provisioning gate归属组件；
- 定义application-owned validated types。

验收：

- 无trait object/dynamic registry；
- HTTP state不暴露Database、Vault path或业务gate；
- Proto/Diesel/Axum类型不进入纯resolver；
- 组件DB私有；
- Operator/Import既有行为测试保持。

### WP3：Device authority与Admission（已完成）

目标：

- 实现Challenge proof分类；
- 实现内存pending review、人工审核、review fencing和activation replay；
- 实现control-key Resume；
- 实现enable/disable/revoke/replacement；

验收：

- Challenge/Proof、pending review、activation commit 和 Enrollment Ready barrier 的 crash cut 全部覆盖；
- SessionReady/lease/socket 的 crash cut 在 production WSS 与 DeviceActor 落地的 WP7 验收；
- 旧authority在replacement activation前可用；
- revoked旧key永久拒绝；
- Enrollment不包含Gateway/Binding。

### WP4：Gateway Component（已完成）

目标：

- 实现Server concrete `GatewayComponent`及当前资源需要的`ingest/materialize`；
- 实现accepted CSR current fact，不持久化原始Client projection；
- Intent Policy、CSR validation、sign/CAS、grant/replacement；
- Client private key/CSR生成、durable artifact与Caddy收敛留在WP9。

验收：

- 签发不持有SQLite事务；
- 所有replacement入口统一；
- exact replay不重签；
- secret/DER日志扫描通过。

### WP5：Binding Component（已完成）

目标：

- 实现Server concrete `BindingComponent`；
- 实现每个unbound Device唯一current negotiation、submission epoch fencing、bounded evaluation和accept/unbind；
- concrete `BindingComponent::ingest` 当前只接收会参与transition的`BindingInput`； production `DeviceActor`在组件调用前校验Binding Actual；
- 一致性读取Contest/Vault；
- 生成Bound/Unbound target；
- Server不建立Prompt Command或HTTP/Panel入口；
- Binding UI由current Intent与本地Session/Home eligibility自动展示。

验收：

- 并发Seat/Device occupancy正确；
- Import不修改Binding；
- password/context来自同一次数据库快照，密码在事务外解密；
- bounded evaluation只产生`SEAT_NOT_FOUND`、`SEAT_UNMAPPED`、`SEAT_OCCUPIED`；
- Binding authority只由accepted Input或显式Unbind改变；
- Server代码不包含Prompt Command，Client UI由Intent自动切换。

### WP6：Runtime、Session与Home Components（已完成）

目标：

- 实现Server concrete Runtime Config、Session Control与Home组件；
- 实现三个Unit-input资源的durable target；Runtime只接受部署配置，Session/Home提供 concrete operator mutation method，不恢复已删除的lock/unlock/terminate/reset Command API；
- concrete component当前不接收不会参与Server transition的Actual； production `DeviceActor`在组件调用前校验fresh Actual；
- WP9已实现Client侧exact graphical session捕获与terminate fencing，以及Home reset的 Prepare/Apply/Verify/Recover与durable completion。

验收：

- epoch overflow与非法持久值fail closed，target只由显式operator mutation推进；
- 同一terminate target在下一次显式推进前保持稳定；
- Home reset target跨组件重建保持durable；
- Runtime Config不允许修改Control Endpoint。

### WP7：DeviceActor与生产WSS（已完成）

目标：

- 实现单连接`device_control::serve_connection`编排入口；
- 使用同一`review_id`的一次性通知交付Enrollment activation结果；
- 实现Registry、Actor、lease fencing、fresh barrier；
- production Actor使用`DeviceControl`中的concrete components，不增加 `StateComponent`、`StateComponents`或dynamic registry；
- 串行组件ingest/materialize；
- 完整snapshot编解码；
- bounded mailbox与outbound背压；
- Registry的`Dirty`/`Evict`原语封装在`DeviceControl`应用用例内部。

验收：

- admission中间状态不泄漏到WSS handler，attach前后exact authority与 lifecycle复查覆盖disable/revoke/replacement竞态；
- 每Device一个current lease；
- 旧frame零写入；
- 首帧前零组件写入；
- partial component commit crash可恢复；
- 500–600 Device模拟负载满足容量目标。

### WP8：Operator HTTP、Web与旧面删除（已完成）

目标：

- 保持HTTP handler只调用component facade或`DeviceControl` application coordination；
- 增加Enrollment、target mutation与convergence查询；
- Operator/Panel query汇总durable current fact与当前在线Actor状态，不在更早WP预建 read DTO；
- 更新generated API。

验收：

- Server、OpenAPI与Web无Device Command/Bundle/Token/Observed旧业务symbol；
- WP9已删除Client旧控制路径使用的Command journal、device token与对应 local-control字段；
- Web不复制Rust enum；
- 所有Active resource target mutation在commit后Dirty；Device disable、revoke与 current control-key replacement在commit后Evict；
- API/generated clean diff。

### WP9：Client Input与Reconciliation（已实现，待审查）

§4.4、§9.4～9.6 定义双会话增量的角色激活、Home 门禁/GDM 重建、Running/foreground 观测及 waiting 展示（队伍资料见 §15.2）。

目标：

- 实现Daemon单一连接循环；
- Gateway/Binding concrete input generation；
- 六资源concrete reconciliation；
- secret splitting、durable artifact和Actual采样；
- 接通Helper/Agent/Caddy。

验收：

- Client不持久化password target；
- Input durable-before-publish；
- Actual verify/re-sample-before-publish；
- 新Target取消旧plan；
- Control建连、握手和发送具有固定deadline，Pending Enrollment通过WebSocket heartbeat有界检测半开连接；
- 离线稳态保持安全。

### WP10：全链路故障与部署签收

TODO(R5)：在最终镜像完成正式模板、从零安装、100/20/10 次重复、冷登录测量和 AT-01～26 签收，并核对发行版本一致。通过标准见[镜像验收标准](https://github.com/4o3F/Natsume/blob/20d331596ee599e3d886c4b9554b74bf6f7833df/packaging/image/acceptance.md)。

目标：

- 端到端Enrollment→Gateway→Binding→Runtime→Session/Home；
- fault injection；
- 真实 Caddy、DOMjudge contract、GDM/GNOME 原生 Wayland 双会话和 package lifecycle；
- backup/restore与rollback rehearsal。

验收：

- 本文验证矩阵全部有可定位证据；
- secret scan无泄漏；
- clean install/upgrade/reboot通过；
- descriptor、migration、OpenAPI和生成代码clean；
- 不存在双协议、双authority或兼容fallback。

## 21. 实施纪律

交给实现模型的约束：

1. 每个WP开始前先读取本文、当前Proto、migration和相关源码。
2. 只把当前机器schema视为实现现状，不把旧代码语义当目标。
3. 不为了让中间commit编译而恢复已删除的Command/Token/Bundle协议。
4. 不创建第二WSS route、第二Proto package或兼容adapter。
5. 不把component内部DB重新上提到Actor或HTTP。
6. 不引入`async-trait`、DI container、event bus、outbox、CQRS或Repository framework，除非有新的明确证据和owner批准。
7. 不在一个WP顺手重构无关组件。
8. 每个mutation先证明transaction提交，再接网络通知。
9. 每个成功状态先证明durability，再发送。
10. 每个 WP 提交前运行与风险相称的本地针对性测试和适用 `prek` hooks；完整 workspace 测试由 CI 执行，分别报告，不声称未运行套件已通过。
11. 每个原子提交先展示 diff 摘要与验证结果，取得人审明确批准才创建 commit；规划批准不是未来实现 commit 的批准。

## 22. 完成判据

本节签收工位 Device Control 目标；第 23 节的打印队列与签名照片成果按各自业务规则验收。

只有全部满足，工位控制目标架构才算落地：

- 本文是唯一人工维护架构文档；
- 协议中没有Command、Bundle、通用payload或资源专用操作packet；
- Server的production `DeviceActor`按固定wire结构显式编排所有concrete Active资源；
- 每个业务组件内部拥有自己的数据库访问和transaction；
- Server Component与Client Reconciler没有共享业务crate；
- HTTP、WSS和本地IPC没有跨transport错误码registry；
- Client/Server只通过typed完整快照协作；
- Enrollment只注册control authority；
- Gateway只在Active Session签发并可确定重放；
- Binding由Intent自动展示并由人工Input协商；
- Runtime、Session、Home全部是Desired State；
- 每Device只有一个current lease；
- 首ClientState barrier前零业务写入；
- 跨组件partial commit可由完整snapshot幂等恢复；
- 数据库没有Command、Observed、Token、Bundle、global revision或通用resource表；
- 密码、private key、CSR/leaf正文不越过规定边界；
- OpenTelemetry trace仅作best-effort可观测性，不充当业务审计或事务证据；
- operational event journal同样有损、可裁剪，业务恢复不依赖它；缺口、停写、降级和未知终点显式呈现，不伪造在线或完整历史；
- 所有已建模业务故障只造成暂时drift或明确fail closed，不产生双authority、错误Binding、旧Session副作用或不可判断投递结果；
- 完整测试、生成物、目标环境和恢复演练通过。

## 23. 单赛事运营平台扩展

### 23.1 范围、组件与交付

在同一仓库和同一个 Server 中增加 Print、Photo 纵向组件，继续使用单赛事和单 writer； 不先引入微服务、Redis／消息中间件、通用调度／插件框架或全局业务审计。 名单写入 authority 仍属于 Contest/Import，工位控制、打印、拍照有各自生命周期。

Windows Print Client、Photo Client 分别安装和交付，不改造为 Linux Agent／Helper 的功能， 不使用 DeviceActor、工位 Target 或 control key。DOMjudge 集成、打印 Client、拍照站具有 独立、最小权限的身份；不持有长期管理员 session，不跳过 TLS 校验。 注册、密钥保护、撤销及接口版本须随对应契约评审，不能由 GUI 默认行为决定。

Server 保存打印文档、当前照片及待处理候选；它们的访问不沿用公开学校 Logo 的策略。 备份与恢复同时覆盖数据库、相关文件和必要身份／信任材料。

### 23.2 DOMjudge 受理、Typst 与排队快照

首期只接受 DOMjudge。`natsume-print-domjudge` 是 Typst 薄 wrapper：

1. 先向 Server 登记请求；不可用立即拒绝，不进行离线收单或建立本地打印队列。
2. 登记成功才排版；生成失败当时尽力报告，回报丢失不补偿，不建立持久 outbox。
3. 上传最终 PDF，Server 校验、确定文档页数并安全保存后才进入就绪 FIFO。
4. wrapper stdout 返回“已入队、未完成”与受理时快照，复用现有 DOMjudge 输出展示。

生成失败和未就绪请求不计入待打印页数。 快照分开显示当前任务前方待领取任务数／最终 PDF 文档页数和当前处理中任务数。请求及阶段重试幂等，不把结果不明当作未受理。 错误回报丢失可能留下结果未回报的准备中请求。

具体版本可能有固定的“已打印” 模板提示，应记录兼容限制，脚本仍明确区分受理和完成。

#### 23.2.1 I1 受理协议与独立交付

wrapper 首版交付 Linux amd64 的独立 Ubuntu／Debian 包，不依赖 `natsume-server` 包；两端可以分机部署，只通过 HTTPS 交换数据，不共享目录、数据库或本机文件路径。DOMjudge 集成以 9.0.x 为核对基线。

Print HTTP 接口的版本由 URL 路径 `/api/v2` 表达，JSON 不携带 `protocol_version`，不以应用发布版本号判断协议兼容性，也不维护独立的 Print 版本常量或共享版本包。来源身份使用专用 Bearer token，不接受 Operator cookie 或工位密钥代替。管理员通过 `POST /api/v2/print/sources` 创建来源，通过 `GET /api/v2/print/sources` 查看非秘密来源资料，通过 `DELETE /api/v2/print/sources/{source_id}` 撤销；这些管理接口要求现有管理员权限。创建请求为 `{ "name": "domjudge-primary" }`；响应含 `source_id`、`name`、`revoked` 和仅本次返回的 `token`，列表不返回 token 或摘要。来源 ID 为 canonical UUIDv7，token 为 `nps1.<source_id>.<64 位小写十六进制随机秘密>`，随机秘密为 32 bytes。Server 只持久化 SHA-256 摘要，认证使用定时安全比较；不记录 token、Authorization header、源代码或 PDF 内容。撤销幂等，返回 204；不存在的来源返回 404。来源名称为 1～128 个 Unicode 字符，不接受控制字符。

wrapper 从部署提供的受限本机文件读取 token，通过严格校验服务器证书的 HTTPS 发送；支持部署提供的 CA，不提供跳过证书校验选项。客户端拒绝重定向，避免向其他地址转发身份；Server 在消费请求体前认证来源，并在提交业务事务时重新确认未撤销。来源只可登记和查看自己的请求，不可枚举其他来源的请求、修改名单或调用工位控制。

| 方法与路径 | 请求 | 成功响应与含义 |
| --- | --- | --- |
| `POST /api/v2/print/requests` | JSON：canonical UUIDv7 `request_id`、`account`、`original_filename`、64 位小写十六进制 `source_sha256` | 200，请求事实；先成功登记，才能执行 Typst |
| `PUT /api/v2/print/requests/{request_id}/document` | `Content-Type: application/pdf`，最终 PDF bytes | 200，持久化入队后的请求事实；相同内容重试返回首次结果 |
| `POST /api/v2/print/requests/{request_id}/generation-failure` | JSON：固定枚举 `code` | 200，已登记的生成失败事实；不附带编译器输出 |
| `GET /api/v2/print/requests/{request_id}` | 无请求体 | 200，当前请求事实与原入队快照，仅用于结果不明核实 |

JSON 使用封闭字段集。`account` 必须严格等于 DOMjudge `[username]`，Server 按现有 `accounts.account` 找到已有 `account_id` 与 team；不 trim、改大小写或按 `[teamid]`、队名、座位猜测。登记保存该 `account_id` 及非秘密展示快照：`account`、`team_name`、`seat_label`。`team_name` 优先使用非空中文名，否则英文名；未分配座位表示为 null。原文件名仅为展示数据，最多 1024 UTF-8 bytes，不接受路径分隔符、NUL 或控制字符，不参与路径构造。源文件哈希用于识别同一请求的登记冲突，不是来源证明或跨请求去重键。

请求事实的 JSON 字段为 `request_id`、`account_id`、`account`、`team_name`、`seat_label`、`state`、`document`、`admission`、`generation_failure`。I1 的 `state` 为 `preparing`、`generation_failed` 或 `ready`。准备中时后三个字段均为 null；生成失败时仅 `generation_failure` 非 null；就绪时仅 `document` 与 `admission` 非 null。`generation_failure` 为上述固定 `code` 字符串；枚举为 `compile_timeout`、`compile_failed`、`document_too_large`、`wrapper_deadline`。`document` 为 `{ "sha256": "…", "bytes": 12345, "pages": 3 }`，页数由 Server 解析最终 PDF 得到，不信任 wrapper 自报。`admission` 为 `{ "ready_sequence": 1, "ahead_tasks": 0, "ahead_pages": 0, "in_progress_tasks": 0 }`，在首次入队事务中持久化；前方任务数与页数只统计当前可领取的等待任务，处理中数统计全场活动尝试。准备中、生成失败、尚未结束重试等待、已完成和次数耗尽的任务不计入前方等待数。重放返回原快照，不随后续领取、完成或名单变化重新计算。

幂等键为 `(source_id, request_id)`。相同登记字段的重试返回已存在请求；同键不同字段返回 409。同一来源可以为相同源码建立不同请求 ID，有意再次打印不被内容哈希合并。不同来源的 ID 空间彼此隔离。上传只允许 `preparing → ready`；相同最终 PDF 的重试返回原结果，不重新计算顺序或快照，不同内容返回 409。生成失败只允许 `preparing → generation_failed`；相同失败枚举可重试，不同枚举、失败后上传、就绪后报失败均返回 409。名单删除或以同账号重建不能把旧登记转给新队伍；上传时重新确认原 `account_id` 与账号的对应事实，失效返回 409，已入队结果不因名单随后变化而改写。

最终 PDF 上传专用限制为 8 MiB，其他接口继续使用 Axum 默认 2 MiB；不增加 Server 请求体读取超时。Server 在完整解析 PDF、确认非加密且有有效页树、页数和 A4 页面后才入队；损坏文档、加密文档、无页文档、非 A4 页面及带主动执行／外部引用的文档拒绝。黑白与单份由固定模板及后续打印端执行。

I1 将最终 PDF 保存为 Print 自有文件，目录由 `[storage].print_documents` 的绝对路径指定，文件名为 Server 计算的 `<sha256>.pdf`，不使用客户端文件名。先在同一目录写入权限为 `0600` 的临时文件并同步文件内容，再以不可覆盖方式发布正式文件、同步目录，最后在短 SQLite 写事务中提交文档摘要、字节数、页数、全局单调就绪序号和首次受理快照；数据库不存 PDF BLOB。重复上传在写事务外比较已有文件内容，正式文件不可原地修改或覆盖。只有文件可靠保存且数据库 COMMIT 后才返回入队成功；文件写入失败不得建立就绪记录，数据库提交失败可能留下无引用文件，不自动删除，也不自动补成入队任务。取消调用者不等于取消已开始的文件操作或数据库提交，结果通过同键查询核实。

所有 Print 表、索引与约束统一由 `00000000000007_print` 建立，包括来源、请求、PDF 元数据、打印机配对、任务执行、尝试和领取回执，不拆成独立的配对或执行 migration。该 Print 基线尚未部署，不为先前开发期间的 Print schema 提供升级或启动修补逻辑；migration 回滚会移除全部 Print 数据表，不会删除 PDF 目录文件。启动时逐份核对所有已入队文件的长度和摘要，缺失或损坏时拒绝提供服务；重复登记和查询就绪结果时也核对文件，不将不可用文档报告为就绪。此核对随文档总量增加启动读取成本。

就绪顺序在数据库事务中分配，不使用登记时间、客户端时间或并发校验完成前的顺序。快照只统计本任务之前已就绪但未领取的任务及其文档页数，涵盖所有来源；准备中和生成失败请求排除。备份在停止唯一 Server 进程后，同时取得包含已提交 WAL 状态的一致 SQLite 副本、PDF 目录及其他必需配置与密钥；不能只复制运行中的主库，也不能只恢复数据库而遗漏 PDF。文档保留期限、无引用文件清理和容量验收由部署维护另行确定，不自动删除或添加未经确认的队伍／任务数量上限。

Web `/print` 提供全场只读执行列表，管理员与查看员均通过 Operator session 调用 `GET /api/v2/print/queue` 和 `GET /api/v2/print/executions`；来源 Bearer token 不能调用这些接口。元数据按 `ready_sequence` 升序返回，由同一个 `PrintQueueEntry` 定义数据库投影与 HTTP 输出，包括来源 ID／名称、请求 ID、登记时的账号／队名／座位快照、原文件名、首次入队序号、文档页数与字节数；界面以该序号关联任务执行状态、已用尝试次数、最近结果与重试可领取时间。两个查询并非同一数据库快照；执行数据缺失时显示未知，不推断为排队。查询不读取 PDF，不依赖当前名单，也不因来源撤销而隐藏其已入队任务。页面每 10 秒刷新，汇总全场已入队任务、页数及各执行状态，筛选不改变汇总口径；刷新失败保留上次数据并标记可能过期。列表不包含准备中或生成失败的请求。

管理员专用 `/print/printers` 和 `/print/sources` 复用已有打印机注册、配对码签发、绑定解除、来源创建与撤销接口；查看员不能访问管理页面。配对码和来源 token 只保存在签发页面的临时状态，不写入浏览器持久存储或 Query mutation cache，离开页面或关闭展示后不恢复。配对码按已知到期时间隐藏，Server 校验仍为准；复制值进入系统剪贴板，页面不自动清空剪贴板。绑定解除和来源撤销需要明确确认，HTTP 409 不被当成成功或自动重试；管理页面不提供强制解绑、重置尝试、取消任务、恢复旧 token、任意 PDF 上传或 Windows 队列远程设置。

接口错误沿用 `{ "title": "…", "status": 400, "code": "INVALID_REQUEST" }` 外壳。无效字段／PDF 返回 400，来源认证失败或撤销返回 401，管理接口角色不足返回 403，自己来源中不存在的请求返回 404，阶段／内容／身份冲突返回 409，PDF 上传超过 8 MiB 返回 413，内部持久化失败返回 500；现有数据库工作准入失败可返回 503。来源认证失败不消费请求体。整个 Print namespace 使用 `Cache-Control: no-store`；不通过错误正文泄漏解析内容、路径或其他来源的存在事实。JSON 字段由 Server HTTP DTO 与 Serde 定义，通过 Specta 直接导出 TypeScript，不手改生成物；路由与状态语义由实际 HTTP 测试验证。

wrapper 接受 `--file`、`--account`、`--original`，可显式传 `--request-id` 用于受控重试；未传时每次独立调用生成新 UUIDv7。配置路径由 `--config <PATH>` 指定，未传时默认为 `/etc/natsume-print-domjudge/config.toml`；显式路径加载失败时直接报错，不回退到默认配置。配置包含 `server_url`、`token_file` 和可选 `ca_certificate`；服务器地址必须是无凭据、路径、查询和片段的 HTTPS origin。部署拥有配置和凭据，包不生成或覆盖 token。源文件必须为常规 UTF-8 文件，最多 256 KiB；拒绝目录、特殊文件和符号链接，不回显内容。源码和展示字段均作为数据进入固定 Typst 模板，不拼接可执行 Typst、shell 或 eval；不接受用户模板、远端资源或任意编译参数。A4、黑白、单份，长行必须换行，不裁掉源码。

包携带校验固定版本 Typst 0.14.2、模板、必要字体与许可，安装及运行不联网下载。编译使用单线程和仅包内字体，不搜索主机字体；隔离临时目录仅含固定模板、数据和源文件，退出清理，不建立持久本地收单／补报队列。编译最多 2 秒，wrapper 从启动到返回总计最多 5 秒，联网、生成和核实共享该总预算；Server 请求体读取仍无超时。超时必须终止并回收编译子进程，子进程 stderr 不直接展示给选手，也不留下无界日志。编译内存隔离和 PHP-FPM 并发容量尚未提供保证。

wrapper 只有确认 `ready` 且收到完整入队快照才返回成功并输出“已入队，尚未打印完成”、前方任务数／页数、处理中数及请求 ID。登记响应丢失时，仅在总预算剩余的范围内以同一请求 ID 和完全相同的登记内容重放一次 POST，由 Server 再次比较原文件名、账号和源码哈希；GET 不含全部登记字段，不能单凭旧就绪结果认定本次登记匹配。上传响应丢失时可用同一 ID 查询，并核对最终 PDF 哈希和长度；仍无法核实时返回非零退出码和“结果无法确认”，不声称一定未受理，不自动创建新请求。生成失败当时在剩余预算内尽力回报；回报丢失保留准备中是诚实的可观察事实。新进程未携带原请求 ID 不是原请求重试；选手再次提交可能产生新任务，不能承诺跨调用 exactly-once。

### 23.3 主动领取、打印尝试与恢复

全场一个共享打印池，FIFO 以最终 PDF 就绪顺序为准。统一 A4、黑白、单份； 单双面等现场统一配置，不做每任务自选。并行完成顺序不保证等同领取顺序。

空闲且有容量的 Client 主动领取，Server 原子确认当前归属。忙／故障打印机不继续领取， 不把大量待处理任务提前搬进一台机器的 spooler。Windows 端在领取和提交前检查队列未报告故障、未设置离线，并枚举全部作业判断活动容量；明确为 `PRINTED` 且没有处理中、故障、删除或未知状态的已完成保留作业不占活动容量，仅为 `COMPLETE` 或仅有保留标记不足以释放容量。作业查询失败或无法完整读取时不领取或提交，不通过删除保留作业释放容量。多打印机与物理队列容量需准确识别， 不能以 HTTP 活跃代替可打印能力，也不能把同一物理设备重复当多个无约束执行容量。

请求、PDF 内容、尝试、Client、打印机／队列与 Windows Job ID 关联明确， 不能按文件名或裸 Job ID 猜测；旧尝试和重复报告不得推进新尝试。 Print Component 持久化恢复所需事实，系统／网络／Client 重启后可恢复或重新开放领取。 领取成功即授予本次执行许可并消耗一次尝试，下载、渲染和驱动准备失败也计入，不增加独立执行授权阶段。同一客户端的固定领取请求 ID 重试返回原分配，不重复计数；活动任务结束前不能用新请求 ID 取得第二个任务，空池轮询不消耗次数。失败或结果未知从 Server 判定结束起等待 30 秒，之后加入当时队尾，不保留原优先位置。

每任务最多三次 Natsume 应用级打印尝试（首次加两次自动重试），之后停止自动执行并暴露错误。 结果不明允许重领，优先自动完成、接受偶发重复出纸，不承诺 exactly-once。

Windows Client 首版面向 Windows 10／11 x64，每个客户端绑定一个 Windows 打印队列，最多一个活动任务；多台客户端共同消费全场 FIFO。同一物理打印机不得通过多个队列或客户端重复注册容量，具体识别与注册屏障随领取协议验证。应用在登录用户下后台／托盘运行，不先做无人登录服务。打印后端允许重写，不强制 SumatraPDF；必须评估 PDF 渲染、适用 Windows 打印路径、准确 Job ID、忙闲与故障观测，不能假定所有设备支持 RAW PDF。提交成功、打印系统报告完成与物理出纸是不同事实。

客户端每 10 秒联系 Server；登记 Windows Job ID 前，连续 60 秒没有有效联系或领取后两分钟仍未完成登记，以先到期限结束本次。两分钟覆盖下载、渲染、驱动准备、取得 Job ID 和 Server 确认，普通联系不能延长。首次提交页面前，客户端须可靠保存精确 Job ID，并收到 Server 对当前尝试及 Job ID 的确认；回复丢失只核对原登记，不创建另一个 Windows 任务，无法确认则尽力中止未完成文档。领取后 Windows 队列被其他程序占用，只在原两分钟内等待，不操作其他任务、不退还次数。

登记 Job ID 后，只有成功核对原队列、Job ID 和精确尝试标签的观察才能续期；连续 60 秒没有有效观察即结束本次，普通联网消息或查询失败不能无限维持归属。缺纸、暂停等状态只要仍能持续核对原任务，就保留本次、显示需要处理，不设固定最长等待时间。仅明确观察到 `PRINTED` 才显示“打印系统报告完成”并停止自动处理；删除、消失或标签不匹配按结果未知结束，有剩余次数则重试，不能当作业务取消，也不得操作标签不匹配的其他任务。失联不强制取消已经开始的物理打印，但旧客户端不能开始新的执行。

完成结果先可靠保存到客户端本地，再自动重试通知 Server；重复通知幂等，回复丢失不重新打印，确认原归属和结果前不领取新任务。迟到的旧结果不能改变后续尝试。客户端重启仅在本地记录完整、Server 归属有效、Windows 任务精确匹配时恢复观察和结果通知，不重新提交；记录损坏或归属不确定时暂停领取并提示处理，不能清空记录后假装空闲。暂停接单只阻止新领取，当前任务继续执行、观察和通知；暂停跨客户端重启和网络恢复保留，必须明确恢复。第一版不提供手动重印、重置次数或隐含取消功能。

Server 持久化尝试、次数、领取幂等关系、归属、Job ID、有效联系或观察时间及等待期限。重启不清空次数、不复活已结束尝试、不重置重试等待；从恢复服务起，仅对已登记 Job ID 且尚未结束的尝试给予 60 秒恢复联系宽限，期间不因联系超时安排后续尝试。尚未登记 Job ID 的尝试仍遵守原两分钟及失联期限。

管理员预先登记物理打印机，为该记录签发一次性配对码；客户端取得独立最小权限凭据，不持有长期管理员 session。配对码为八位排除易混淆字符的字母数字，分两组各四位显示，输入不区分大小写，十分钟有效；每台打印机只有一个有效未用码，重新签发使旧码失效，成功使用使码失效，输错不销毁正确码。同一网络来源每分钟最多五次配对尝试，全局每分钟最多六十次，超限等待六十秒；使用真实连接来源而非任意转发头，拒绝信息不透露配对码或打印机是否存在。

配对须完整确认；客户端未确认整个流程成功就清除未完成凭据、停止领取并要求新码，不自动恢复中断配对。网络中断可能在 Server 留下未完成或客户端未确认的绑定，管理员须明确清除残留后重新签发。已有绑定不能被新配对静默替换；原客户端仍有未结束尝试时不能更换，即使原电脑损坏也先完成既定失联处理。更换不重置次数、不跳过等待、不产生额外执行许可。管理员负责核对 Windows 队列与物理打印机的映射。

首个 Windows 后端候选使用系统自带的 `Windows.Data.Pdf` 按页渲染到 300 DPI 的灰度位图，再经 GDI 提交；不安装或运行时下载 PDF 渲染器。驱动设置请求并复查 A4、黑白、单份、固定缩放；单双面保留现场队列配置。整页按比例缩放到可打印区域，不裁切源码。`StartDocW` 的返回值提供准确 Job ID，页面提交前先调用同步身份记录边界；查询同时核对队列、Job ID 与 `Natsume/<attempt_id>` 文档标签。`JOB_STATUS_COMPLETE` 仅表示已交给设备，`JOB_STATUS_PRINTED` 仅表示 spooler 报告打印；驱动对设置和完成标记的解释仍需现场验证。打印后端是客户端内部库，不提供独立诊断命令或诊断记录格式；客户端采用正常应用启动入口，选择服务器和打印机、显示状态并执行领取流程。

#### 23.3.1 打印机登记与客户端配对协议

打印机 ID 和客户端 ID 均为 canonical UUIDv7。客户端令牌为 `npc1.<client_id>.<64 位小写十六进制随机秘密>`，随机秘密为 32 bytes；Server 仅保存 SHA-256 摘要，以定时安全比较核对凭据。配对码在 Server 也只保存规范化后内容的摘要，不保存或在列表中返回明文。码字符集合为 `23456789ABCDEFGHJKLMNPQRSTUVWXYZ`，接受八位连续输入或中间一个连字符的四加四分组，忽略输入首尾空白、接受大小写字母。

| 方法与路径 | 身份与请求 | 成功结果 |
| --- | --- | --- |
| `POST /api/v2/print/printers` | 管理员 session，`{ "name": "主打印机" }` | 200，打印机非秘密资料 |
| `GET /api/v2/print/printers` | 管理员 session | 200，打印机非秘密资料数组 |
| `POST /api/v2/print/printers/{printer_id}/pairing-code` | 管理员 session，无请求体 | 200，`printer_id`、仅本次返回的 `code`、`expires_at_unix_ms` |
| `DELETE /api/v2/print/printers/{printer_id}/binding` | 管理员 session，无请求体 | 204，明确清除绑定及未用配对码，使旧凭据失效；已有活动尝试时拒绝 |
| `POST /api/v2/print/client/pair` | 无管理员身份，`{ "code": "ABCD-2345" }` | 200，`printer_id`、`client_id`、仅本次返回的 `token`；此时待确认 |
| `POST /api/v2/print/client/confirmation` | 独立客户端 Bearer token，无请求体 | 200，绑定已确认的打印机非秘密资料 |

打印机非秘密资料为 `printer_id`、`name`、可空的 `client_id`、`client_confirmed` 和可空的 `pairing_expires_at_unix_ms`；名称为 1～128 个 Unicode 字符，不接受控制字符。已有待确认或已确认绑定时，签发新码返回 409，必须先明确解除绑定。确认可幂等处理，但不能取回令牌或重新签发凭据；客户端未确认整体成功仍须遵循中断配对作废规则，不能凭该接口自动恢复旧配对。数据库事务原子消费配对码并建立待确认绑定，并发使用同一码最多成功一次，失败事务不消费码。

结构化请求使用封闭字段集；非法字段或 JSON 返回 400，无效、未知、已用或过期码统一返回 401，避免透露打印机存在事实。配对速率限制在读取请求体前执行，仅使用 TLS listener 提供的实际来源 IP，统一 IPv4 与其 IPv6 映射表示；不信任 `X-Forwarded-For` 等任意转发头，缺少实际来源时拒绝处理。超限返回 429、`RATE_LIMITED` 和 `Retry-After: 60`。单进程限流状态在内存中维护且有界，进程重启会清空，不作为持久身份事实。所有响应继续使用 Print namespace 的 `Cache-Control: no-store`；查看员、来源令牌和客户端令牌不能调用管理员接口，Operator session 或来源令牌不能代替客户端确认凭据。

客户端令牌仅用于客户端接口，领取前须检查绑定已经确认。

#### 23.3.2 Server 执行协议与持久化

执行接口只接受已确认配对的独立客户端 Bearer token，不接受 Operator session、DOMjudge 来源令牌或待确认凭据。HTTP 中间件在读取请求体前完成认证；每次业务事务再次核对当前绑定、凭据摘要和 confirmed 状态。客户端只可查询、下载和推进自己持有的尝试；其他客户端的尝试与不存在的尝试统一返回 404。撤销后的旧凭据返回 401，不能继续读取过去的尝试。所有响应保留 `Cache-Control: no-store`，不提供任意路径下载。

| 方法与路径 | 请求 | 成功结果 |
| --- | --- | --- |
| `POST /api/v2/print/client/claims` | `{ "request_id": "canonical UUIDv7", "queue_name": "Windows 队列名" }` | 200，分配的尝试，或空池时的 JSON null |
| `GET /api/v2/print/client/attempts/current` | 无请求体 | 200，当前活动尝试或 JSON null；不续期 |
| `GET /api/v2/print/client/attempts/{attempt_id}` | 无请求体 | 200，自己的原尝试及其当前状态，包括已结束结果；不续期 |
| `GET /api/v2/print/client/attempts/{attempt_id}/document` | 无请求体 | 200，当前活动尝试对应的 PDF；读取文件后再次核对绑定、归属和期限，不续期 |
| `PUT /api/v2/print/client/attempts/{attempt_id}/job` | `{ "queue_name": "原队列名", "job_id": 42, "label": "Natsume/<attempt_id>" }` | 200，登记后的尝试；重复同一登记不续期、不另建 Windows 任务 |
| `POST /api/v2/print/client/attempts/{attempt_id}/reports` | 下述固定报告枚举 | 200，持久化后的原尝试状态 |
| `GET /api/v2/print/executions` | Operator session，admin 或 viewer | 200，非秘密执行状态数组，通过 `ready_sequence` 对应现有队列元数据 |
| `POST /api/v2/print/executions/{ready_sequence}/requeue` | admin Operator session；`{ "expected_requeue_count": 0 }` | 204，将当前已耗尽的任务重新入队，开启最多三次尝试的新一轮 |

领取请求 ID 的幂等范围是当前客户端 ID。已接受的空池结果同样保存回执，重发该 ID 仍返回 null；下一次轮询使用新 ID。分配成功的 ID 永远对应原尝试，重放不会领取后来排队的任务，也不会因原尝试结束而重新计次。相同 ID 改变队列名返回 409；客户端持有活动尝试时使用新 ID 也返回 409。队列名为 1～256 个 Unicode 字符，不接受控制字符，仅作为本客户端选择和观察 Windows 队列的精确名称。客户端必须先确认队列空闲且可用，再发起领取。

尝试响应包含 `attempt_id`、`ready_sequence`、`printer_id`、`client_id`、`attempt_number`、`queue_name`、`label`、`state`、领取时间、准备绝对期限、有效联系／观察期限、最后联系时间、可空的最后有效观察时间、可空的 `job_id` 与结束时间，以及文档摘要、字节数和页数。ID 为 canonical UUIDv7，标签固定为 `Natsume/<attempt_id>`，Job ID 为 1～4294967295 的 JSON 整数。整数与时间在 TypeScript 中生成 JSON number，可空字段仍为必需字段，不混同字段省略。尝试状态为 `preparing`、`observing`、`printed`、`failed`、`unknown`；`printed` 仅表示客户端明确报告打印系统的 `PRINTED`。

报告使用封闭字段集：`{ "kind": "contact" }`、`{ "kind": "observed", "job": { "queue_name": "…", "job_id": 42, "label": "…" } }`、同样携带 `job` 的 `printed`，以及不携带 `job` 的 `failed`、`unknown`。只有 Job ID、原队列名和精确尝试标签全部相同，观察才有效。`observed` 包括仍能精确核对原任务的缺纸、暂停等情况；`COMPLETE` 不能报告为 `printed`。消失、删除、标签不匹配或无法证明结果时报告 `unknown`，不能借此取消业务任务。业务失败报告只使用固定枚举，不携带驱动输出、文件路径、源码或 PDF 内容。

登记前的 `contact` 更新最后联系时间并延长 60 秒失联期限，但不延长领取后两分钟的准备期限。登记 Job ID 后，`contact` 只记录联系事实，不延长归属；有效 `observed` 才更新最后观察时间和 60 秒期限。首次 Job ID 登记开启观察期限，重放登记不是新的观察；冲突 Job ID、队列或标签返回 409。到期判定使用 Server 数据库时间，等于截止时间即到期；迟到的联系、登记或结果都不能复活已结束尝试。重复或迟到报告返回原尝试的持久状态，不改变当前新尝试，客户端必须检查响应状态而不是只检查 HTTP 200。

`print_jobs` 保存业务任务状态、已用次数、可重新领取时间、排序序号和最后结果，`print_attempts` 保存每次授权执行的归属、期限、联系与观察事实及结束结果，`print_claims` 保存包括空池结果在内的领取回执。首次受理快照和 `print_documents.ready_sequence` 保持不变。初次排队与重试统一按可领取时间、同时间内的持久排序序号排序；失败或未知在 Server 判定结束时确定 30 秒后的可领取时间。新任务在这 30 秒内排到其前方，在该期限之后入队则排到其后方，即使期间没有轮询或进程重启也不改变顺序。每轮三次预算耗尽后不再自动分配。管理员可以将 `exhausted` 任务重新入队；Server 在同一写事务内检查状态和 `expected_requeue_count`，将 `requeue_count` 加一、本轮 `attempts_used` 置零，并以当前数据库时间和新的排序序号排到已可领取任务之后。不重新受理文档，不修改 PDF、受理序号或入队快照，也不删除旧尝试和领取回执。重复请求或过期轮次返回 409，不能重复增加轮次；不存在的受理序号返回 404，非法路径、负轮次或非封闭请求字段返回 400。管理员认证和权限检查先于请求体读取，查看员、来源凭据和客户端凭据不能执行此操作。

迁移 `00000000000008_print_requeue` 在业务任务和尝试中保存 `requeue_count`，已有记录从零开始。尝试号在每轮内仍为 1～3，唯一性由受理序号、轮次和尝试号共同保证；原尝试 ID、标签和 Job 身份不改变，客户端报文与恢复规则不变。迁移在外键约束开启时保留所有活动尝试和领取回执。发生过手动重新入队后，回退该迁移会拒绝执行，不能通过丢弃新轮次历史恢复旧表结构。

Print 组件拥有按尝试期限触发的到期检查循环，Server 组合层显式启动该任务，由 `BackgroundTasks` 管理其取消、等待和异常释放，`serve` 命令不直接调用 Print 循环。循环收到正常关闭信号后停止发起新检查，已经开始的事务完成后再退出。相关业务事务也检查到期，检查失败通过 tracing 记录并在后续检查重试；任务异常退出在关闭等待时以保留源错误的 Snafu 错误报告，日志不包含 panic 内容。任务状态、次数、回执、结束结果及重试等待在同一 `Database::write` 事务内改变；数据库唯一约束同时防止同一任务、客户端或打印机存在多个活动尝试。启动完成文档核对后，仅为已登记 Job ID 且尚未结束的尝试设置从恢复时刻起的 60 秒观察宽限，不伪造新的联系或观察时间；未登记尝试保持原期限，终态和重试等待不重置。解除打印机绑定的事务先判定到期，再拒绝仍有活动尝试的打印机，不能以网络离线代替尝试结束。

执行状态查询返回 `ready_sequence`、`state`、本轮 `attempts_used`、从零开始的手动入队次数 `requeue_count`、可空的 `retry_at_unix_ms` 和可空的 `last_outcome`；`last_outcome` 保留最近一次历史尝试的结果。Web 显示当前轮次和本轮已用次数，仅向管理员在 `exhausted` 文件详情中提供单条重新入队按钮，不提供批量入口。确认框要求管理员检查实际出纸和 Windows 队列，并明确接受可能重复打印的风险。确认期间执行状态或轮次改变会禁用提交；请求失败后刷新执行状态，不自动重复提交，用户需要重新检查后确认。任务状态为 `queued`、`active`、`waiting`、`completed`、`exhausted`；等待期结束后查询呈现为 `queued`。它不返回客户端秘密、凭据摘要或文件路径。`/print/queue` 保持原有入队元数据契约，Web 将其与执行状态关联。Server 验证入口为 `cargo test --frozen -p natsume-server --lib print`、`cargo test --frozen -p natsume-server --test schema_contract`、`cargo test --frozen -p natsume-print-domjudge`、`cargo xtask schema`、`cargo xtask api --check` 和 `prek run --all-files`；上述检查通过。Server 与 DOMjudge wrapper 常规测试集各保留一个需要真实 Typst 环境的 ignored 测试。

#### 23.3.3 Windows 客户端执行与本地恢复

`natsume-print-client` 在已登录 Windows 用户下运行正常应用入口，通过配置固定 HTTPS origin、Windows 队列和本地状态目录。图形入口采用 Slint 的 Windows winit 后端和软件渲染，按配置、配对和日常工作台组织，提供阶段及原 Job 身份展示、暂停／恢复与确认后正常退出，并通过安全封装提供托盘；支持 CI 构建便携 ZIP，不提供安装器。工作台分开展示领取开关与当前工作，设置弹层只读显示活动配置。界面固定采用浅色调色板，正文、标准输入控件和确认弹层不跟随系统深色主题改变。配置与启动方法见[客户端说明](../crates/natsume-print-client/README.md)。客户端不持有 Operator session，不使用 DOMjudge 来源凭据，不提供诊断命令或任意远程执行入口。

图形线程通过有界命令通道控制单个应用流程，通过只含非秘密展示信息的最新快照读取状态；现有 Engine 继续独占执行、持久化与恢复决策，窗口不直接操作任务记录或打印句柄。新配置以排他创建方式写入，不覆盖已有文件；未指定 `--config` 时只打开设置窗口，不启动领取或建立本地执行记录。界面阶段与配对状态由实际应用状态投影，任务摘要包含已知序号、尝试号、Job ID 和原作业标签，不包含配对码、令牌或文档。Windows 桌面操作仅在用户点击后选择文件、打开配置目录或原队列、复制诊断摘要，不提供任务清理、重置或手动重印。正常关闭窗口在托盘可用时只隐藏，事件循环显式保持运行；托盘不可用时打开正常退出确认。退出请求在命令通道满时持续尝试投递，停止新提交并等待已启动原生调用，界面线程不强行中止打印。当前保留控制台承载 tracing，正式发布的日志保存、控制台隐藏、安装及登录启动策略另行确定。

配对令牌保存到当前用户的 Windows `PasswordVault`，本地只保存来源 origin、队列、非秘密绑定身份、暂停状态和当前执行阶段。未完整确认的绑定在下次启动时清除未完成凭据，要求管理员清理 Server 残留并签发新码；不自动恢复中断配对。TLS 校验不允许跳过，不使用系统代理或重定向；JSON 使用 URL `/api/v2` 下的封闭字段集，不引入独立协议版本字段。

本地状态使用有单实例锁的仅追加记录，每条包含递增序号、完整状态和 SHA-256 校验，写入后同步文件。校验发现半条尾部、缺失、损坏或身份不一致时停止领取，不截断、不回退到旧空闲记录，也不以重新配对消除原尝试。校验不是防恶意修改的认证，目录须由当前用户及管理员控制。记录暂不自动压缩或清理，长期运行需监控空间。

执行阶段为 `idle → claiming → preparing → starting → observing → reporting → idle`。固定领取请求 ID 先于请求保存；`starting` 先于原生提交保存，准确 Job ID 先于登记和第一页保存。登记回复丢失只重试同一个 Job ID；未取得当前有效归属和准确 Job 身份的确认时，原生后端中止未结束文档，不再建立另一个 Windows 作业。队列被其他程序抢占但尚未建立作业时，仍在原尝试和原期限内等待，不另领或延长期限。

```mermaid
sequenceDiagram
    participant C as 客户端流程
    participant L as 本地执行记录
    participant S as Server Print
    participant W as 原生打印后端
    C->>L: 保存领取请求 ID 并同步
    C->>S: 以该 ID 领取并下载 PDF
    C->>L: 保存 starting 并同步
    C->>W: 提交一次原生执行
    W-->>C: StartDoc 返回准确 Job ID
    C->>L: 保存原尝试与 Job ID 并同步
    C->>S: 登记原队列、Job ID 和标签
    S-->>C: 确认原尝试仍有效且 Job 身份一致
    C-->>W: 允许提交第一页
    loop 仍能精确观察原作业
        C->>W: 按原队列、Job ID 和标签查询
        W-->>C: 原作业状态
        C->>S: 报告有效观察
    end
    C->>L: 保存最终待报告结果并同步
    C->>S: 补报同一原尝试结果
    S-->>C: 返回原尝试终态
    C->>L: 清除当前工作
```

原生提交在独立工作线程中执行，拥有该线程上的打印机句柄、设备上下文和 WinRT 初始化；客户端流程仍可联系 Server 并精确观察原作业。只有提交线程结束后才把 `PRINTED` 保存为待报告完成；`COMPLETE`、作业消失、删除和标签不匹配不证明成功。重启遇到完整 Job 身份时只恢复观察和补报，不重新提交；遇到没有 Job ID 的中断 `starting` 时停止领取，要求核实处理。Server 返回原终态后才清除当前本地工作，迟到结果不推进后续尝试。

首次完成配对后默认暂停，新领取必须明确恢复；暂停跨重启保留，不中止当前工作。正常退出停止新提交，等待已经运行的提交线程返回并保留后续观察或补报状态。原生驱动可能阻塞，不能保证立即关闭。

执行核心已通过 Windows 原生测试和 Clippy，并完成 Adobe PDF 单任务和连续双任务软件联调。Linux 单元测试使用本地 HTTPS 服务、打印与凭据替身及无桌面显示的软件窗口替身，覆盖执行恢复和界面交互。Windows 原型已确认编译、启动及浅色文字显示正常；文件选择、系统快捷操作、配置加载及界面内打印执行待验证。网络与中断恢复按单元测试验收；实体打印机的驱动、纸张、缩放、故障观测及出纸待验收。

### 23.4 离线工作区与队伍优先拍摄组

Photo Client 首次联网登记来源、信任和非秘密名单快照，之后可离线搜索、收图、 重照、确认、导出并在重启后恢复。不使用含密码的原始 XLSX 或 DOMjudge 全量导出 ZIP 作为初始化资料，不依赖在线 Operator cookie 或 Web 缓存维持本地工作区。

管理员沿用 Operator 登录，创建独立 Photo source 并签发十分钟一次性配对码。Photo Client 先在本地保存 Ed25519 签名密钥，再用配对码、公钥与版本兑换一小时的 Photo 专用初始化凭据；本地可靠保存后回显 enrollment ID 与公钥确认绑定。凭据不复用 Operator、Print 或 Device 授权，Server 只保存配对码和凭据的哈希。启用且尚未完成初始化的来源，可由管理员明确替换 enrollment（包括已确认绑定）；替换在同一事务中失效旧绑定、公钥和 token，并移除未完成快照引用，重新绑定后发布新快照。普通发码不能隐式覆盖绑定，已完成来源禁止重置；禁用可恢复，撤销永久生效。

初始化快照获取使用 `POST /photo/client/initialization`，因为首次请求会写缓存与数据库；复用 ServerLifecycle mutation 准入、在途跟踪与停止等待。资源 GET 保持只读。普通 `POST /photo/sources/{source_id}/pairing-code` 不重置授权；显式重置使用独立的 `POST /photo/sources/{source_id}/reset-enrollment`，生成新码与失效旧绑定在同一事务内完成，并形成可区分的 OperatorRequest 路由分类。

PhotoComponent 通过构造参数持有共享 Arc<ContestComponent>，初始化编排由 Photo 自身完成，不设置外部转发协调器。Contest 提供非秘密名单和按学校名称解析的 PNG；Photo 拥有来源验证、快照发布与存储。`natsume-photo-protocol` 统一配对、确认、完成的请求和响应、初始化快照、不同用途的规范 UUIDv7 类型、摘要、格式版本、资源限额和发布／安装校验；Bearer token 对 Client 不透明，其内部编码只由 Server 解析；不承载数据库、HTTP 或 Windows 凭据逻辑。私有缓存启动时校验 owner／权限，运行时以固定目录句柄进行相对打开，拒绝符号链接；容量拒绝给出 Retry-After，Client 只对快照获取与资源下载做有界重试，不自动重试配对和完成操作。Print／Photo 共用配对原语与一分钟阻断机制，各自保留独立领域预算。

首次下载发布来源专属、不可变的初始化 JSON 快照，包含独立 dataset ID、initialization ID、七字段队伍名单与按 organization ID 关联的 PNG 校徽目录。名单保持 Contest 原有队伍／账号／学校／座位关联语义，但只选择 account_id、account、organization_id、学校及队伍的中英文名，不读取密码或输出座位、credential revision。校徽归 Contest 解析并转换为保持原尺寸的 PNG；同校共用，缺失或名称匹配不唯一时省略，已匹配但损坏时整体失败。Client 不配置默认展示图；没有照片时展示留空。

快照先同步资源文件，再提交数据库中的 JSON 与哈希；同一绑定内重试及 Server 重启返回相同字节，不追随实时名单／校徽变更。资源下载只允许访问本来源已发布快照列出的哈希。Client 校验并可靠保存后，以 initialization ID、JSON 原始字节 SHA-256 与稳定 request ID 提交完成；Server 持久化完成回执并关闭该来源全部下载，同一完成请求可在凭据过期后重放，其他 request ID 冲突，禁用／撤销仍拒绝。Photo 新增独立来源、数据集元信息及初始化表，不改写名单、座位或其他业务表；未发布的中断缓存保留供维护，不自动回收。

Windows Photo Client 将签名种子和初始化凭据保存到当前用户凭据库，非秘密的来源、信任 origin、客户端身份和恢复阶段保存在目标同级的初始化日志中。只接受 HTTPS origin，不跟随重定向，不跳过证书验证；可显式配置部署 CA。Client 在暂存工作区内校验名单、校徽和原始 JSON 哈希，先记录稳定完成请求，再通知 Server；完成响应丢失时只重放同一回执，本地文件损坏则停止。收到成功回执后发布正式工作区，重试发布与日常打开不依赖网络。管理员替换未完成来源后，Client 使用新目标路径和新码重新初始化，旧失败日志不自动改绑；旧暂存及未引用快照文件保留供维护。完成与替换在事务内竞争：完成先提交则拒绝替换，替换先提交则旧凭据不能发布或完成。未完成目录不冒充正式目标，不自动覆盖已有工作区；日志中断恢复及文件发布遵守各平台文件同步语义，Windows 不宣称与 Unix 父目录 fsync 相同的断电保证。

Client 在创建初始化目录之前取得目标同级排他锁；只有没有配对标记或其他业务事实的空目录／空首记录可以恢复为新初始化。verify、publish、doctor 共同验证严格授权字段及凭据库私钥与公钥匹配，完成前不通过则不关闭下载权。工作区可写所有者持有进程级文件锁，拍摄会话延长该锁的生命周期；doctor 通过只读连接检查，不声称拥有拍摄权限。

`CaptureSession` 拥有 Session 和收图命令的顺序协调，Ingestion 仅接收明确的会话上下文处理文件，不拥有队伍选择策略。操作先发布快照再应答。周期扫描先比较元数据，未变原图不每轮全量哈希；保留全局每三十秒至多一个原图的有界内容复核，以覆盖保留元数据的改写，这类改写的发现延迟随目录大小增长。消失来源告警可明确确认处理，返回的来源仍需人工归属，不因切队而自动归到下一队。任务失败发布停止状态并通过 shutdown 返回。

工作区读写能力由类型区分，只有持有工作区写所有权的入口可以拍摄；只读和可写打开均校验就绪、名单和资源，授权绑定由初始化与离线诊断另行校验。初始化所有权与工作区写所有权分别由自己的模块创建，不能互换；实际副作用任务结束前不得因调用方取消而释放所有权。日志只通过明确的阶段转换提交。标记和授权资料以完整、同步且不覆盖的方式发布，已经验证的下载可修复同摘要缓存。完成前及正式发布前校验本地资料，发布消费已经验证的工作区，保持写入排他，不重复扫描资源。

初始化使用共享的规范 ID、公钥、格式和资源类型；持久化表示在 Photo 私有数据库边界映射和校验，不在 handler 中组织事务。Client 区分用户输入的服务器 URL 与验证后的 HTTPS origin，凭据、本地授权和恢复资料使用同一个规范 origin。管理员可修正的非法名单以 409 冲突拒绝发布，错误日志保留脱敏的具体原因；持久化损坏仍是内部错误。

摄影师窗口与选手展示窗口分开，流程为：

```text
先选定队伍 → 选手屏显示队伍资料（不包含座位号）→ 口头核对，摄影师开始本队拍摄组
  → 拍摄／收图，持续展示本组最新有效候选
  → 不满意则继续重拍，所有照片仍属于本组
  → 摄影师确认实际显示的具体队伍／照片／呈现版本，锁定成品
  → 本组已知读取、复制／移动、校验、归档完成 → 才允许下一队
```

组内迟到的异步解码不得覆盖更新预览，确认竞态不得选择选手未见的图片； 确认后新到图可归档，但不能自动替换成品。拍摄组锁定队伍，纠正、放弃或补拍均显式操作。 未确认／未采用图留本地，不因重照自动删除，不上传为成品。 已有成品在新图确认前保留；未发送旧待发布项不能继续冒充当前成品，已送达／结果不明的 提交按 Server 当前事实处理，不能假装撤回已发生的接收。

### 23.5 热文件夹与安全接管

`CaptureSession` 拥有队伍选择、拍摄组、任务登记、暂停／恢复和对外状态；私有 Ingestion 根据当前组身份报告来源事实，不修改 Session。原生目录通知和文件归档是私有低层能力，不反向依赖会话策略。拍摄和数据库任务延长工作区写所有权，操作先发布状态再应答，停止时等待已启动归档并报告失败。

首期只监控热文件夹，JPEG／PNG 输入，不做 RAW 显影、相机 SDK、远程快门或实时协作修图。 通知只用于发现，须处理未写完、重复事件、同名变更、重启补扫、解码限额和失败恢复。 客户端工作区保留稳定素材身份与归属，预览不引用会被上游覆盖的源路径。只有完整、有效的目录枚举才能确认待归档源消失：移除其 pending 并结束准确的组任务，同时在内存快照保留源路径和原组的待核对事实，不伪造归档成功。同轮新路径保守待核对；目录不可读仍暂停，已有归档不因源消失被删除。

复制／移动均可配置，默认模式另定规格（建议复制）。移动必须先安全接管并持久化再移除 同一源文件，覆盖跨卷／中断／删除失败／源文件被替换，不能丢图或盲删新文件。 无活动组的来图先待归组，不自动挂下一队；未确认图片允许显式排除／纠正归组。 Client 必须等待所有已知归档工作，但无法证明相机／上游没有尚未到达的照片； 安静窗口不等于可靠相机批次结束，未知跨组迟到也不能靠时间戳自动证明归属。

### 23.6 成果包、接收与外部图片交付

Server 成果使用独立配置 `[storage].photo_results`（默认从数据库路径派生 `.photo-results`），不能与初始化目录重叠。启动校验服务账号拥有的 0700 根目录及 uploads、staging、objects、exports 子目录，持有目录句柄拒绝符号链接，不更改现有权限或清扫未知文件。migration 10 仅新增 photo_import_jobs 与 photo_submissions，不修改账号、队伍或座位表。图片在磁盘，以摘要和格式命名的不可变文件可自然共享；格式及长度存于 submission，不另建对象表。

admin `POST /photo/imports` 流式写入 application/zip，64 KiB 缓冲，实际输入最多 8 GiB，空闲读取三十秒、整体十五分钟。读取请求体之前在共享写事务中检查 uploading/processing 并登记新任务，作为唯一上传队列准入；Busy 返回 503/Retry-After。仅记录开始及最终字节数，不逐 MiB 写进度。文件与目录同步后记录 processing 并返回 202；`GET /photo/imports/{import_id}` 查询任务。任务状态为 uploading、processing、ready、committed、failed；processing 同时涵盖待验证与运行中，图片数量只在验证完成时记录。启动将残留 uploading 终结为 failed/interrupted，完整 processing 输入可重新验证。后台验证遇到暂时性数据库故障时持续重试，间隔从 50 毫秒起逐次翻倍，最长 5 秒。单个任务遇到不可重试的基础设施故障时，Server 将其记为 failed/storage 并继续处理后续任务，完整上传包只在 ready 或 failed 状态提交后删除。后台处理由 BackgroundTasks 管理；目录 flock 阻止不同进程同时处理同一目录，并非额外上传配额。

验证先有界预检 ZIP/ZIP64 的目录及文件集合，再从可信来源的完成初始化校验签名和原始队伍身份，逐图核对实际字节、SHA-256、真实格式、尺寸及完整解码。一次解码一图，单图 8000 万像素、320 MiB 分配，包级限额沿用协议。发布文件后在短事务中再次授权并检查 Manifest ID/规范化内容摘要，写 ready；此时没有提交或当前照片业务事实。任务不重复保存 source_id/initialization_id，授权上下文来自已验证 Manifest；每个来源至多一个完成初始化。基础设施失败由后台生命周期报告；中断 staging/无引用对象留待维护，不盲目删除。

`PhotoComponent` 自己开启 read/write 事务，在同一事务内通过 ContestComponent::photo_roster_in 取得当前名单并一次建立按 account_id 索引的 PhotoRoster，执行预览、commit 与 decisions；同步事务辅助函数只在组件内部可见。所有 Photo HTTP 路由直接使用同一个 Arc<PhotoComponent>，错误经统一 from_photo 入口映射；HTTP 只解析和映射。新增 photo_submissions 保存原始 source/submission/result/import 身份、不可变原 account_id/account、assigned_account_id、图片摘要/格式/长度、state 及唯一一份 submission revision。当前照片只由 state=active 和 assigned_account_id 表达，部分唯一索引保证每个目标至多一条 active。没有 team_photos、关联版本号或 NULL 墓碑。

admin `GET /photo/imports/{id}/preview` 查看投影，`POST /photo/imports/{id}/commit` 明确接收。预览、接收和处理审核决定前，服务端重新校验已保存的 manifest，并核对验证时记录的 Manifest ID、规范化签名输入的 SHA-256 摘要和图片数。多个结果共用同一张图片时只计一次。校验失败或任一项不符时拒绝操作。首照 active，不同补拍 pending_review，同图新成果 superseded，原队伍不在当前名单时 needs_association。同 source 的 submission/result 身份不得改变原始内容；重复 commit/换包不重复接收或推进版本。`POST /photo/imports/{id}/decisions` 使用 submission_id、expected_submission_revision 与 action 对象（对象内仍以 action 标签区分 reject/activate）；reject 拒绝待处理项，activate 只传目标 account_id，由 Server 当前名单取得 account。空目标 expected_current=null，替换携带预期 source_id/submission_id，检测普通的过时目标；没有独立目标 revision 或原关联版本的 ABA 保证。替换在同一事务中先 supersede 旧提交，再激活新提交并递增该提交 revision。原始队伍仍存在时只能分配给它；原队伍失效时才允许明确改配其他目标。首次验证对照可信初始化校验签名，发布、接收和决定在写事务中重查来源授权；只读预览在来源禁用或撤销后仍可查看，不重复验签。预览批量读取提交与当前关联，不按条目查询。已接收照片不因来源撤销被删除。已保存签名 manifest 是不可变来源凭据，submission 列是用于查询和状态转换的持久化投影；仅新提交输入需要与现有身份交叉核对。

目标身份采用稳定 account_id：同 ID 修改用户名仍有效，导出使用当前用户名；删除后同名重建的新 ID 不继承照片。名单校验在一个共享事务内批量完成。待处理读取和预览通过同一规则把失效 active/pending_review 投影为 needs_association，读取不写状态。`GET /photo/submissions` 使用完整的 source/submission 游标，默认 50、最多 100；`GET /photo/photos` 不分页，按 account_id 排序一次返回全部有效照片记录的 JSON 数组，不提供分页参数，也不返回 next。Photo 私有 SQL 在 LIMIT 前筛选需处理项或当前有效分配，没有逐行 association 回查，也不要求调用者穿过空 entries 页。

admin `GET /photo/photos/{account_id}/image` 返回已验证照片，`POST /photo/exports` 固定当前有效 active 快照（最多 2000 张），事务外打开文件并生成 ZIP。文件名为当前外部 account 加 .jpg/.png；拒绝路径字符、Windows 保留名、尾部空格/点、超长和保守大小写冲突，缺失或损坏整包失败。STORE、64 KiB 缓冲和实际摘要校验保持协议 8 GiB 预算；无照片输出空 ZIP。导出使用私有 exports 下 O_TMPFILE，文件系统须支持，服务描述符限额须容纳 2000 个对象句柄。一个导出名额、两个单图名额由准备 IO 和 ReaderStream 文件读取持有；取消时受 ServerLifecycle 跟踪的清理任务等待实际文件读取结束后释放，生成/下载各十五分钟，断开或停服释放匿名文件。所有新增写路由具有独立审计分类，不记录请求体、凭据或图像内容。Web Panel 的 Team photos、Photo imports、Photo sources 页面仅管理员可见，覆盖来源管理、成果包上传／预览／接收／决定及两类导出；Server 不提供导入任务列表，页面按 import_id 打开既有任务。

只有确认成品交付。Photo Client 仅首次初始化联网，之后全程离线；Manifest、签名与成品图片组成一个 ZIP，经 Web Panel 一次上传。Server 使用有界流式解压和验证，限制压缩包、条目、解压总量与图像解码资源，不整包加载到内存。成果包携带格式／来源／初始化上下文、稳定队伍身份、外部 Team ID、成果身份及图片哈希，由登记拍照站签名，不能仅以可重写的哈希清单充当来源证明。

首期成果契约位于 `natsume-photo-protocol::results`。`manifest.json` 是封闭字段的 `{ "manifest": { ... }, "signature": "..." }` 信封；manifest 包含数值 `format_version: 1`、仅允许 `team_results` 的 kind、manifest_id、context、signing_public_key 和 results。context 使用现有 source_id、dataset_id、initialization_id 及初始化原始 JSON 的 initialization_sha256，不另造同义身份。results 每项包含持久化 result_id、submission_id、account_id、外部 account、image_sha256、image_bytes、image_format（jpeg/png）、width、height；不包含本地路径、座位、原片、凭据或默认图片用途。

签名输入为 UTF-8 领域前缀 `Natsume/Photo/team-results/v1`、一个零字节，再拼接 RFC 8785 JCS 编码的完整 manifest 对象；Ed25519 签名编码为 128 个小写十六进制字符。JSON 属性按 JCS 规则规范化，results 数组按 account_id 的 UTF-8 字节序严格升序；不在验签时重排数组或修剪账号。未知／重复 JSON 字段、重复队伍／外部 account／result_id／submission_id 整体拒绝。验签必须对照外部可信的初始化上下文和登记公钥，不能把信封中自带的公钥当成来源授权。

输入 Manifest 在解析前限制为 4 MiB、1～2000 项。单图非零且最多 50 MiB、最多 8000 万像素；相同哈希的格式、尺寸和字节数必须一致，文件路径只由哈希和封闭格式生成 `images/<sha256>.jpg/png`。完整 ZIP 与累计解压总量分别最多 8 GiB，最多 2001 个文件条目，目录元数据最多 4 MiB；清单按去重后图片字节累计，并在 8 GiB 中预留 4 MiB Manifest 和 4 MiB ZIP 元数据。归档写入／接收仍须检查实际字节，协议预算不代替流式计数、实际图片校验或来源状态检查。

相同 manifest_id 的业务内容必须固定；同一成果重复导出沿用已经持久化的 result_id、submission_id，补拍成功产生新身份。Client 导出前固定当前成果及读取句柄，记录非秘密内容指纹与 Manifest 身份以供重试；完整关包并安全发布后才报告本地导出成功。签名不证明现场实际呈现或选手满意，Client 导出成功也不表示 Server 已接收。

先整包验证签名、完整性和文件安全，再逐项接收。重复成果幂等；同队不同图保留当前值， 显式确认替换，不按导入时间／客户端时钟自动覆盖。名单移除、重建或不匹配的项保留待处理， 其他有效项继续接收，不按队名、校名或复用账号猜测 identity。 人工重新关联与替换须针对仍有效的当前事实，避免过时确认覆盖更新决定。

Server 管理当前成品和待处理候选，不做原片云盘、全量历史、历史回滚或协作编辑。 签名成果包与按 `TeamID.jpg/png` 的外部图片交付不同：Client 导出自身成果，Server 汇总当前成品。 现有导出以 `account` 为外部 Team ID，内部队伍身份沿用 `account_id`，不是座位号或新 UUID。 实际 DOMjudge／Pyrite 的 ID、扩展名与路径仍需核对；检测 Windows 保留名、大小写冲突等， 不能静默改名、覆盖或漏图后声称成功。成品方向、尺寸、格式与元数据策略在确认前确定。

admin `POST /photo/exports/pyrite` 导出 Pyrite CDP 素材 ZIP，复用当前名单与有效 active 成品的同一读事务快照，不新增数据库表。包内包含 `teams/<account>.jpg`、`affiliations/INST-xxx.png`、最小 `config.toml` 和 `roster.json`；即使无图也创建两个图片目录。照片统一 JPEG：已有 JPEG 原样复制并核验摘要，PNG 在原尺寸按质量 95 转 JPEG、透明区域填白，不改变存储原图。校徽由 Contest 持有一个共享图像处理名额，批次目录只扫描一次并按学校去重；PNG 校验后保留原字节，其他格式转换 PNG，缺失或匹配不明确时省略；损坏、读取失败、非法文件名或保守大小写冲突使整包失败。名单包含全部当前 Photo 队伍及中英文学校／队名、外部 id、`INST-xxx` organization_id、可空照片／校徽包内路径，不含密码、密钥或本地路径。沿用磁盘匿名文件、8 GiB 实际写入上限、共享 Photo 导出名额与下载生命周期，审计归入 PhotoExports。生成在单个阻塞任务中完成，tracing 记录总生成耗时、图片数量及输出字节数。

Pyrite 当前从 DOMjudge `event-feed.ndjson` 读取学校／队伍名称和比赛记录，不读取附带的 `roster.json`；Natsume 不伪造完整比赛事件流。使用者需另从 DOMjudge 取得完整事件流，核对其中 team.id 等于 account、organization.id 等于 `INST-xxx`，与素材共同组成 CDP。配置仅声明 `[presentation]` 的 `logo_extension = "png"`、`team_photo_extension = "jpg"`；已有 CDP 配置须合并这两项，不覆盖人工配置。名单 JSON 用于资料交付及核对，素材包本身不是可直接滚榜的完整 CDP。

### 23.7 GUI 及目标环境验证

Photo Client 核心逻辑采用 Rust，GUI 采用 Slint。原生界面参考提供的摄影工作台模板，操作窗口与只读选手窗口分离。启动时检测显示器；双屏由用户分别选择操作屏和展示屏，展示屏默认全屏；单屏先提示“选择单屏启动”，确认后打开两个非全屏窗口。没有照片时展示留空，不引入座位数据或工位 Waiting 界面。必须验证中文 IME／长名称、双窗口／混合 DPI／拔插、最新图／确认竞态、离线重启、干净 Windows 安装及实际资源开销；界面演示不能代替这些生产验收。

Slint 不直接移植现有强制 Wayland／D-Bus Agent；需核对 Windows backend、renderer、 字体与原生运行库。Tauri 可复用纯 UI，不复用在线 Panel 登录／轮询为离线生命周期； 须处理 WebView2 离线部署、逐窗口权限、受限本地图片访问，不把私钥交给 JS， 也不用 Base64／JSON 事件高频传送全分辨率照片。展示窗口不得继承摄影师全部能力。

打印引擎与 GUI 独立验证，使用实际设备取得 Job ID、容量、故障与恢复证据。

### 23.8 实施与验收边界

先确认公开契约、限额、身份与生命周期，再将源码迁移、原 roster 归位、打印闭环和照片闭环 分别审阅。实际共享消费者出现时才提领域／成果包，不先制造空抽象；独立事实验证可并行， 共享源码写入须隔离工作树并遵守单 writer，重型 Windows renderer 构建受资源预算约束。 规划认可不自动授权实现提交、远程 Issue 或发布，逐个原子提交遵守人审门槛。

平台完成至少证明：

- 新包命名／路径一致，现有 binary、协议、打包与密码语义回归，生成物由源重建；
- Server 不可用拒绝新打印，生成错误尽力回报、就绪 FIFO 和 stdout 快照语义正确；
- 并发领取不重复授予活动尝试，忙端不贪领，旧结果 fencing、三次预算与结果不明恢复成立；
- 明确打印系统证据的设备限制，不把提交或队列完成伪称通用物理出纸证明；
- 拍照初始化不泄密，离线重启可恢复，队伍优先、连续重拍、准确确认及归档屏障成立；
- 复制／移动、半写入、覆盖、异常退出和源图变更不丢素材、不误归组、不盲删；
- 成果包抗篡改、重复幂等、名单漂移逐项处理、替换明确，真实外部系统图片匹配；
- 无未经同意的照片历史／素材云盘，文件限额、授权、清理及备份恢复明确；
- Slint／Tauri 选择和打印后端取得 Windows 实机证据，部署支持矩阵与运行依赖清楚。
