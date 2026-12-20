# Project Natsume

[![CI](https://github.com/4o3F/Natsume/actions/workflows/ci.yml/badge.svg?branch=v2)](https://github.com/4o3F/Natsume/actions/workflows/ci.yml?query=branch%3Av2) [![Latest release](https://img.shields.io/github/v/release/4o3F/Natsume)](https://github.com/4o3F/Natsume/releases/latest) [![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue)](LICENSE) [![Rust](https://img.shields.io/badge/Rust-000000?logo=rust&logoColor=white)](Cargo.toml) [![TypeScript](https://img.shields.io/badge/TypeScript-3178C6?logo=typescript&logoColor=white)](web/package.json)

Workstation orchestration for on-site programming contests.

> [!NOTE]
> Natsume V2 was deployed at the **ICPC 2026 Xi'an Regional Contest**, which hosted **over 400 participating teams**.

Natsume connects a contest roster, physical seats, managed Ubuntu workstations, and DOMjudge through one operator panel. Prepare the roster, enroll devices, bind them to seats, and manage the waiting screen and contest desktop from a central Server.

[Feature gallery](#feature-gallery) · [Acknowledgements](#acknowledgements) · [Architecture](#architecture) · [Documentation](#core-documentation) · [Development](#get-started-in-development)

## Project goals

One Server manages a single on-site contest, with a design target of approximately 500–600 workstations.

DOMjudge provides judging; Natsume handles contest operations. Multi-contest hosting, Server HA, arbitrary remote shells, and file management are outside the project scope.

## Core features

- **Contest preparation:** drag-and-drop XLSX roster import, a redacted change preview before commit, bilingual team and school metadata, school-logo checks, and DOMjudge ZIP export. Exports contain account passwords and must be handled as sensitive files; the panel does not display those passwords.
- **Enrollment and device lifecycle:** an explicit enrollment window for automatic approval, manual review when closed, and independent Enabled, Disabled, and Revoked filters for ongoing fleet management.
- **Seats and accounts:** seat-to-device binding, quick identification of unbound seats, row-level state colors, and account searches by username, seat, Chinese or English team name, and school.
- **Session, Home, and power control:** show the waiting screen or contest desktop, terminate contest sessions, reset contestant Home data, and request confirmed shutdown of online enabled devices. Bulk submissions expose per-device acceptance or rejection; shutdown requests expire after 60 seconds.
- **Live readiness:** automatically refreshed views of connection state and Gateway, Binding, Runtime, Session, and Home convergence, with refresh indicators on the Devices, Seats, and Targets pages.
- **Contestant experience:** a native GNOME Wayland waiting screen with team, school, seat, and offline information; a separate full GNOME contest desktop; and a local HTTPS gateway for DOMjudge automatic login.
- **Printing:** an independently packaged DOMjudge HTTPS/Typst wrapper, durable Server queue and native Windows client with pairing, persisted execution, recovery and desktop controls. Windows portable ZIPs use the shared CI and Release flow.

## Feature gallery

The seven Web views below show the current production panel with synthetic API fixtures. Seat setup and Waiting are native Slint UI previews with sample data on an isolated virtual display. All images are 2880 × 2160, rendered at 2× scale without stretching or cropping. Click any image to view it at full resolution; see the [capture guide](docs/screenshots/README.md) to refresh them.

<!-- Screenshot contract: Web viewport 1440 x 1080 at DPR 2; native preview logical size 1440 x 1080 at scale 2. All PNGs are 2880 x 2160. Keep one equal-column table; capture actual UI without stretching or cropping. -->
<table width="100%">
  <tr>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/preparation.png"><img src="docs/screenshots/preparation.png" alt="Preparation: Upload XLSX rosters and check school logos." width="288"></a><br>
      <strong>Preparation</strong><br>
      Upload XLSX rosters and check school logos.
    </td>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/enrollment.png"><img src="docs/screenshots/enrollment.png" alt="Enrollment: Review new devices and control enrollment." width="288"></a><br>
      <strong>Enrollment</strong><br>
      Review new devices and control enrollment.
    </td>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/accounts.png"><img src="docs/screenshots/accounts.png" alt="Accounts: Search usernames, seats, teams, and schools." width="288"></a><br>
      <strong>Accounts</strong><br>
      Search usernames, seats, teams, and schools.
    </td>
  </tr>
  <tr>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/seats.png"><img src="docs/screenshots/seats.png" alt="Seats: View the seat map, binding coverage, and seats that need a device." width="288"></a><br>
      <strong>Seats</strong><br>
      View the seat map, binding coverage, and seats that need a device.
    </td>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/devices.png"><img src="docs/screenshots/devices.png" alt="Devices: Filter devices and inspect seat bindings, convergence, and connection history." width="288"></a><br>
      <strong>Devices</strong><br>
      Filter devices and inspect seat bindings, convergence, and connection history.
    </td>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/targets.png"><img src="docs/screenshots/targets.png" alt="Targets: Set Session and Home targets and request confirmed shutdown." width="288"></a><br>
      <strong>Targets</strong><br>
      Set Session and Home targets and request confirmed shutdown.
    </td>
  </tr>
  <tr>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/users.png"><img src="docs/screenshots/users.png" alt="Users: Manage operators, roles, and registration invitations." width="288"></a><br>
      <strong>Users</strong><br>
      Manage operators, roles, and registration invitations.
    </td>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/seat-setup.png"><img src="docs/screenshots/seat-setup.png" alt="Seat setup: Bind this workstation to its assigned seat." width="288"></a><br>
      <strong>Seat setup</strong><br>
      Bind this workstation to its assigned seat.
    </td>
    <td width="33.33%" align="center" valign="top">
      <a href="docs/screenshots/waiting.png"><img src="docs/screenshots/waiting.png" alt="Waiting screen: Show the bound team, school, seat, and offline status." width="288"></a><br>
      <strong>Waiting screen</strong><br>
      Show the bound team, school, seat, and offline status.
    </td>
  </tr>
</table>

## Acknowledgements

Special thanks to my good friend [@Runa798](https://github.com/Runa798) for generously covering the project's LLM costs and supporting its development.

## Architecture

The [architecture document](docs/architecture.md) is the sole manually maintained architecture authority and describes the target state.

| Component                       | Location                                                 | Responsibility                                                                                                                                                                                    |
| ------------------------------- | -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Server                          | [`crates/natsume-server/`](crates/natsume-server/)                                     | Rust, Axum, and SQLite/Diesel; owns committed contest data, operator sessions, enrollment, bindings, credentials, and desired state. Serves HTTPS APIs, device WSS, and the production Web panel. |
| DOMjudge print wrapper          | [`crates/natsume-print-domjudge/`](crates/natsume-print-domjudge/) | Independently deployed HTTPS client with fixed Typst/template/fonts; registers and uploads documents without sharing Server files. |
| Operator panel                  | [`web/`](web/)                                           | React, TypeScript, and shadcn/ui; uses TypeScript types generated directly from Server HTTP DTOs with Specta and exposes administrator and viewer workflows.                                                                            |
| Device Daemon                   | [`crates/natsume-workstation-daemon/`](crates/natsume-workstation-daemon/)         | Owns workstation identity, the authenticated control connection, local state reconciliation, and Caddy configuration.                                                                             |
| Privileged Helper               | [`crates/natsume-workstation-helper/`](crates/natsume-workstation-helper/) | Provides a closed set of privileged system operations over typed D-Bus; has no network role or arbitrary command interface.                                                                       |
| Session Agent                   | [`crates/natsume-workstation-agent/`](crates/natsume-workstation-agent/)         | Renders Waiting and seat-binding UI with Slint/Skia inside the GNOME Kiosk Wayland session.                                                                                                       |
| Shared contracts                | [`crates/`](crates/)                                     | Device Control Protobuf and typed local D-Bus interfaces.                                                                                                       |
| Packaging and image integration | [`packaging/`](packaging/)                               | Server, workstation Client and independent DOMjudge-wrapper Debian packages, verified runtime inputs, service integration, and the image-builder handoff.                                                                                         |

The panel talks to Server over HTTPS. Device Daemons use authenticated WSS with Protobuf and reconcile complete desired state, rather than consuming a remote command queue. On each workstation, the Daemon coordinates the Helper and Agent through typed local IPC. Caddy provides the loopback HTTPS path to DOMjudge; the Agent does not contact Server or receive account credentials.

## Core documentation

Most operational and product documents are currently written in Chinese.

| Document                                                                                                                  | Start here when you need to…                                                                   |
| ------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| [Documentation index](docs/README.md)                                                                                     | Find maintained architecture, deployment, and development guides.                                                      |
| [Architecture](docs/architecture.md)                                                                                      | Understand ownership, protocols, trust boundaries, data models, and verification requirements. |
| [Deployment and operations](docs/operations-deployment.zh-CN.md)                                                          | Provision TLS, bootstrap Server, install Client, and plan backup or recovery.                  |
| [Client environment requirements](docs/client-environment.zh-CN.md) | Understand the required OS, accounts, desktop sessions and Home behavior; image adaptation belongs to the image project. |
| [Packaging](packaging/README.md) | Prepare dependencies and assets, build applications and generate Debian packages. |
| [Server guide](crates/natsume-server/README.md), [Web guide](web/README.md), and [roster import guide](crates/natsume-server/docs/roster.md)              | Work on a specific application surface or the XLSX format.                                     |
| [Issue workflow](docs/agents/issue-tracker.md)                                                                            | Track requirements and changes in GitHub Issues.                                               |

## Get started in development

> [!WARNING]
> The Server has undergone a human audit. Client development was AI-led, primarily using **GPT-6 Astra**, and the Client has **not undergone a complete human audit**. Its architecture and design still have shortcomings and need further human review and refinement.

### 1. Prepare the toolchain

Use Linux with Ubuntu 24.04 as the deployment baseline. Install Git, rustup, the Node.js version in [`web/.node-version`](web/.node-version), pnpm 12.x and `prek` 0.5.0 or newer. Rustup selects the toolchain in [`rust-toolchain.toml`](rust-toolchain.toml). Only the benchmark scripts and their hook require Deno. Use the version in [`.deno-version`](.deno-version) when checking `bench/` or running all default hooks.

Install the native build and test prerequisites on Ubuntu.

```bash
sudo apt-get install --yes build-essential pkg-config dbus-daemon fonts-noto-cjk \
  libfontconfig1-dev libgl1-mesa-dev libudev-dev
```

From the repository root:

```bash
rustup show                         # Install/select the repository toolchain
cargo install cargo-deny --version 0.20.2 --locked
cargo install cargo-nextest --version 0.9.150 --locked
cargo xtask prepare rust web        # Fetch Cargo dependencies, Skia and Web dependencies
prek install                        # Enable this checkout's pre-commit hook
```

On Linux, `cargo xtask test rust` and `cargo xtask test client` use cargo-nextest 0.9.150 to isolate Helper tests in separate processes so they do not inherit file locks across tests. Other crates use `cargo test`.

### 2. Run the Web panel

```bash
pnpm --dir web dev --host 127.0.0.1
```

Open the local URL printed by Vite. Its `/api` proxy requires a configured Server at `https://127.0.0.1:8443` and a real operator login. For a working local backend, follow the [Server guide](crates/natsume-server/README.md) and [deployment runbook](docs/operations-deployment.zh-CN.md) to provision configuration, TLS/CA material, and an initial operator. Server modes read the fixed `/etc/natsume-server/config.toml`, not command-line configuration flags.

For UI-only work, the Playwright suite uses intercepted API fixtures and needs no running Server:

```bash
pnpm --dir web exec playwright install --with-deps chromium
pnpm --dir web e2e
```

### 3. Build, check, and update contracts

```bash
cargo xtask check                         # Run Rust Clippy and Web type checks
cargo xtask build                         # Build Rust release binaries and Web assets
prek run --all-files                      # Run all default hooks
prek run --all-files --hook-stage manual  # Run workspace Clippy, Rust tests and Web tests
```

Run `cargo xtask help` to list the build commands. Use `cargo xtask prepare` to download inputs and repeat it when dependencies or tool inputs change. If preparation fails, check the command output, working directory and exit code. Resolve the tool, registry or network problem and retry the same command before continuing. Keep locked versions unchanged. The check, test, build, API export and packaging commands use prepared inputs and run their Cargo subprocesses offline.

On Linux, select `rust`, `web`, `server`, `client` or `print-domjudge`. Use `shared` to check or test cross-platform crates without preparing delivery assets. Build `photo-client` and `print-client` natively on Windows with the same commands. See [Packaging](packaging/README.md#windows-portable-packages) for platform selection, tools, Debs and portable ZIPs.

At commit time, `prek` selects hooks by changed path. It checks benchmark scripts, dependency policy, Rust formatting, Clippy for affected crates, and Web formatting and lint. Shared Cargo or toolchain changes trigger workspace Clippy. The manual stage runs workspace Clippy and the Rust and Web test suites.

CI runs Rust checks and tests on Ubuntu and Windows, including the xtask and portable staging tests. Linux also runs benchmark checks and the dependency audit. Web and browser checks run separately. Once these checks pass, the native matrix builds and packages Server, workstation Client and the DOMjudge wrapper on Ubuntu, and Photo Client and Print Client on Windows. Server also checks generated TypeScript bindings and database schemas. Only Rust dependency compilation is cached. Every selected target is prepared even on a cache hit. Tag releases collect the Debs and ZIPs and generate combined checksums.

When changing the HTTP API, run `cargo xtask api` after preparation and include the regenerated TypeScript bindings. Do not edit generated contracts by hand. Exact dependencies belong to lockfiles; package inputs and release procedures belong to [`packaging/`](packaging/README.md). Running the full Client requires the provisioned GNOME dual-session image, not just a development build.

## License

[GNU AGPL-3.0-or-later](LICENSE).
