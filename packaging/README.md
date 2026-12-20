# Packaging

This directory owns the Linux Debian manifests, Windows portable-package documentation, package-owned runtime files and prepared assets. nFPM packages Linux Rust/Web outputs and verified runtime assets; Windows applications are built natively and packaged as ZIPs. Packages exclude site configuration, certificates, credentials, task records and ignored experiments; deployment inputs are provided separately.

| Path | Responsibility |
| --- | --- |
| `server/` | `natsume-server` manifest, runtime rootfs and postinstall |
| `client/` | `natsume-client` manifest, runtime rootfs, fixed PAM/Kiosk entry points and maintainer scripts |
| [print-domjudge/](print-domjudge/README.md) | Independent `natsume-print-domjudge` wrapper, pinned Typst/template/fonts, deployment example and standalone package builder |
| [print-client/](print-client/README.md) | Windows print-client portable-package instructions; no installer or deployment data |
| [manifest.json](manifest.json) | Fixed download URLs, versions and SHA-256 values for all build tools and runtime assets |
| [`../xtask/src/prepare.rs`](../xtask/src/prepare.rs) | Fetch locked dependencies and prepare tools, runtime assets and the Client avatar |
| [`../xtask/src/build.rs`](../xtask/src/build.rs) | Run offline checks, tests, HTTP type export, schema checks and production builds |
| [`../xtask/src/targets.rs`](../xtask/src/targets.rs) | Define package contents, delivery platforms and Rust check platforms |
| [`../xtask/src/package.rs`](../xtask/src/package.rs) | Generate native Debs or Windows ZIPs from prepared assets and prebuilt binaries |
| [`../xtask/src/package/windows.rs`](../xtask/src/package/windows.rs) | Stage declared Windows executables, documentation, metadata and checksums and verify ZIP round trips |
| [`../xtask/src/native_deps.rs`](../xtask/src/native_deps.rs) | Install declared Ubuntu builder prerequisites |
| [`../xtask/src/release.rs`](../xtask/src/release.rs) | Validate tag versions, verify expected packages and publish GitHub Releases |
| [`../xtask/src/readiness.rs`](../xtask/src/readiness.rs) | Record and check each target’s preparation fingerprint |
| [`../.github/actions/prepare-build/action.yml`](../.github/actions/prepare-build/action.yml) | Install the toolchain, configure the Rust cache and prepare the selected target |

## Client environment

Client installs Helper/Daemon/Agent and its package-owned runtime integration. Its [environment requirements](../docs/client-environment.zh-CN.md) are maintained in `docs/`, not included in the Deb. The image project supplies accounts, desktop configuration, distribution adaptation, Home templates and installer behavior, and owns target-machine acceptance.

## Build inputs and checks

Use Linux amd64 with the repository Rust toolchain and native build dependencies. Run `cargo xtask` from the repository root. Preparation needs curl, tar and xz. Install Node.js and pnpm for Web and Server builds, and Debian `dpkg-dev` for `dpkg-shlibdeps` when packaging Server or the DOMjudge wrapper. Preparation supplies nFPM.

Linux workspace and Client tests additionally require cargo-nextest **0.9.150**, installed with `cargo install cargo-nextest --version 0.9.150 --locked`. Helper tests use process isolation to avoid intermittent failures caused by fork inheriting flock descriptors; other crates retain `cargo test`, including documentation tests. `cargo xtask test rust` and `cargo xtask test client` first run Cargo tests excluding Helper, then run `cargo nextest run -p natsume-workstation-helper --all-features --frozen` with the same offline environment. Helper currently has no documentation tests or `tests/` directory. Missing nextest stops the task with installation guidance. CI installs the pinned runner only in Linux Shared checks before workspace tests; module delivery jobs do not repeat tests. Windows tests do not require nextest.

```sh
cargo xtask prepare                       # Download dependencies, tools and runtime assets
cargo xtask check                         # Run Rust Clippy and Web type checks
cargo xtask build server client print-domjudge
cargo xtask package                       # Write all three Debs to dist/packages/
```

`cargo xtask prepare` fetches locked Cargo dependencies, performs a frozen pnpm install inside `web/` and prepares nFPM, Caddy, Typst, fonts, licenses and the Client avatar for the selected targets. [`manifest.json`](manifest.json) records fixed URLs, versions and checksums. Preparation rejects corrupt cached files. Tools and downloads live under `target/build/` and the printing runtime under `target/print-domjudge/runtime`. Preparation records an input fingerprint for each target. Rerun it when that target's dependencies or assets change.

Linux Rust workspace and Client preparation download the pinned Skia archive, check its version against `Cargo.lock` and verify its SHA-256. Compilation reads the archive through a local file URL. The Agent enables Skia's `no-compile` feature to prevent a source-build download fallback. Server and wrapper preparation skip Skia. Install local toolchains and system packages before running preparation.

Checks, tests and builds use the prepared inputs and offline Cargo subprocesses. `cargo xtask package` consumes the release binaries and, for Server, `web/dist`. It fills the selected nFPM manifests and invokes the prepared nFPM. To package only Client, run `cargo xtask prepare client`, `cargo xtask build client` and `cargo xtask package client`. The [wrapper](print-domjudge/README.md#build-and-package) follows the same three steps. All xtask commands require Cargo, including Web preparation. Client and wrapper builds run without Node.js.

`VERSION` overrides the Cargo workspace version; `--version` takes precedence over it. All three manifests preserve the supplied Debian version without SemVer normalization, including revisions such as `2.10.3-1`. `--ci` appends `~ci1` only when no explicit version is supplied. `ARCH` is restricted to `amd64`. `RUST_RELEASE_DIR` selects an exact prebuilt directory, with relative paths rooted at the repository; an empty value is rejected. Without it, packaging uses `CARGO_TARGET_DIR/release` or `target/release`. `--output` or `NATSUME_PACKAGE_OUTPUT` selects the output directory. Supplying prebuilt binaries does not trigger compilation; `prepare print-domjudge` with `RUST_RELEASE_DIR` also skips Cargo fetching. The manifests' Caddy/avatar/runtime paths are filled from the prepared assets, not deployment files.

The Client avatar is resolved from the public `4o3f` Gravatar profile during prepare and downloaded as a 512 × 512 PNG. It is baked into the Deb at `/usr/share/natsume/author-avatar.png` (0644), not committed or compiled into Rust. Download/format failures stop preparation without replacing the previous image; its SHA-256 is logged. A later prepare may fetch a changed avatar. Builds, installation scripts and the running Agent never fetch it.

[CI](../.github/workflows/ci.yml) runs Rust formatting, Clippy and workspace tests on both Ubuntu and Windows. Linux also checks the benchmark scripts and dependency policy. Web checks cover formatting, lint, types, unit tests and browser tests. Once all shared and Web checks pass, the delivery matrix builds and packages Server, workstation Client and the DOMjudge wrapper on Ubuntu, and Photo Client and Print Client on Windows. Each job uploads `package-<module>-<runner.os>-amd64` from `dist/packages/ci/`. A failed matrix job cancels unfinished jobs in the same matrix.

The Server job compares temporary TypeScript output with the committed bindings using `cargo xtask api --check`. It uses Diesel CLI and rustfmt to check both schemas with `cargo xtask schema`. Server builds the production Web assets. The [native Print commands](print-domjudge/README.md#opt-in-tests) remain opt-in.

Third-party license texts are prepared with the assets, not duplicated in Git. Client preparation extracts Caddy's LICENSE and Skia's LICENSE_SKIA from their checksum-verified archives and installs them under `/usr/share/doc/natsume-client/licenses/`. Prebuilt Client preparation also needs the pinned Skia archive for this notice, even when preparation skips the workspace dependency fetch. Typst's LICENSE/NOTICE come from its verified archive, and the font's OFL is a checksum-pinned download; they remain in the wrapper Deb. The printing font is copied to a stable runtime filename independently of its download-cache name. Downloads occur only during prepare. The wrapper separately includes the repository's own `LICENSE`.

Configuration examples are installed under `/usr/share/doc/natsume-{client,server}/`. Image configuration, desktop users, Home mounts and service startup belong to deployment, not Deb construction.

## Windows portable packages

Use native Windows x64 with the repository Rust toolchain, MSVC build tools, Windows SDK and PowerShell 7 (`pwsh`). Both Windows packages build without Node.js, pnpm, nFPM or Linux workstation assets. Run each command only after the previous one succeeds.

```powershell
cargo xtask prepare print-client
if ($LASTEXITCODE -ne 0) { throw 'Preparation failed; do not continue.' }
cargo xtask check print-client
if ($LASTEXITCODE -ne 0) { throw 'Checks failed.' }
cargo xtask test print-client
if ($LASTEXITCODE -ne 0) { throw 'Tests failed.' }
cargo xtask build print-client
if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }
cargo xtask package print-client --ci
if ($LASTEXITCODE -ne 0) { throw 'Packaging failed.' }
```

Preparation fetches locked Cargo dependencies. Check, test and release build use frozen dependencies. Packaging reads the prebuilt binaries. The output is `dist/packages/natsume-print-client_<version>_windows_amd64.zip`. Without an explicit version, Windows uses the Cargo workspace version, with `-ci.1` added for `--ci`; explicit `--version` or `VERSION` must be SemVer. Linux retains its existing Debian version rules, including `~ci1`. `RUST_RELEASE_DIR`, `CARGO_TARGET_DIR`, `--output` and `NATSUME_PACKAGE_OUTPUT` work as for Linux. With `RUST_RELEASE_DIR` set, package preparation skips the workspace dependency fetch.

Each ZIP contains only its declared amd64 PE executables, public README, project `LICENSE`, `package.json` and `SHA256SUMS`. No wildcard copies a build directory. Package metadata records name, version, Windows platform, amd64 architecture and executable names. Packaging creates the ZIP in a temporary directory, extracts it and compares every file and hash before publishing the archive. The package version is an artifact label and does not rewrite the binary's compiled Cargo version. The ZIP does not install runtime libraries, drivers or trust roots.

[`xtask/src/targets.rs`](../xtask/src/targets.rs) declares delivery and Rust check platforms separately. Linux `all` selects Rust, Web and the Linux packages. Windows `all` selects the two Windows packages. Explicit cross-platform package selections fail before preparation. CI and the manual hooks use `cargo xtask check rust` and `cargo xtask test rust` to cover the whole workspace on Windows and all Linux-supported crates on Linux, including the Windows clients' shared logic.

Every delivery module uses the same matrix and preparation action. The workflow directly declares its module, runner and native prerequisites; package definitions own supported platforms, crates, binaries, formats and build inputs. Regression tests check that every package has exactly one matrix entry on the correct runner. Add a Rust Windows application through its source, target definition, public package README and one matrix entry; existing job steps and the Release asset loop handle it. Declare its actual Rust check platforms rather than adding empty Linux implementations. `cargo xtask check shared` and `cargo xtask test shared` verify supported cross-platform crates without preparing Linux delivery assets. Additional packaging formats or runtime assets require explicit implementation.

## CI preparation and Rust caching

The shared action installs the pinned Rust toolchain before calling `cargo xtask native-deps` on Linux. It installs Node.js and pnpm for Web and Server, then runs `cargo xtask prepare` for each selected target. Only shared Rust checks and module builds enable the Rust compilation cache. The Web job and the release version and publication jobs install Rust with caching disabled. The two release jobs run `cargo xtask release version` and `cargo xtask release publish packages` directly without target preparation.

Rust cache keys distinguish OS, module and declared native runner and incorporate the native-input manifest, compiler/toolchain, Cargo manifests/lockfiles and compilation environment. Compiled dependencies live under `target/cargo`, separate from preparation state. Workspace applications and incremental output are not persisted by the cache action. Only successful `v2` push jobs save this cache; pull requests and tag releases may restore it. Cache eviction or a miss affects performance, not correctness, and hits never skip preparation or validation.

CI installs Deno only for the Linux benchmark checks. Deno modules, pnpm dependencies and fixed assets have no persistent CI cache. Preparation markers, extracted runtime directories, avatars, final packages, credentials and business data stay out of the Rust cache. Frozen dependency installation and fixed-asset checksum checks still run on cache hits.

## Version releases

Push a tag such as `v2.3.2` to run [release.yml](../.github/workflows/release.yml). The workflow accepts `vMAJOR.MINOR.PATCH` and SemVer prerelease suffixes such as `v2.3.2-rc.1` (no build metadata). It reuses the full CI workflow at the tagged commit; all jobs must pass before GitHub Release publication. Linux branch/PR CI derives `<workspace version>~ci1` from `Cargo.toml`; Windows uses `<workspace version>-ci.1` unless the reusable workflow receives the corresponding explicit version.

Each release includes `natsume-client_<version>_amd64.deb`, `natsume-server_<version>_amd64.deb`, `natsume-print-domjudge_<version>_amd64.deb`, the ZIP for every Windows package target, and a combined `SHA256SUMS`, with automatically generated release notes. Version-specific notes and migration guidance belong in [GitHub Releases](https://github.com/4o3F/Natsume/releases), not separate files in the repository. For prereleases, `v2.3.2-rc.1` becomes Debian version `2.3.2~rc.1`, which sorts before `2.3.2`; Windows ZIPs retain `2.3.2-rc.1`. The reusable CI workflow accepts separate `package_version` and `release_version` inputs for these formats. Publication reads expected deliveries from the package definitions rather than a matrix-generation job output, and checks Debian metadata and each expected Windows ZIP's integrity, name, version, platform and architecture before including it. Missing or mismatched Windows output prevents publication. The GitHub Release is marked as a prerelease and is not made latest. Download all release packages and the checksum file into one directory and run `sha256sum --check SHA256SUMS` to verify them. To verify only selected downloaded packages, use `sha256sum --ignore-missing --check SHA256SUMS`; the independent wrapper does not require installing the other two packages.

Publishing uses the workflow's `GITHUB_TOKEN` with `contents: write` only in the publish job; it needs no site secrets. The tag must already exist remotely, and an existing release is not overwritten.

## Deployment configuration

Deployment supplies separate configuration for the paired workstation system and the independently deployed wrapper:

- Client: `/etc/natsume/config.toml`, containing `[server]` (IP literal and port) and `[site]` (Gateway hostname).
- Server: `/etc/natsume-server/config.toml`, containing `[listen]`, `[log]`, `[storage]`, `[tls]`, `[site]` (Gateway hostname, certificate expiry and contest end), `[trust]` (Control/Local Origin CA paths), and `[runtime]` (the required canonical HTTPS `domjudge_origin`).
- DOMjudge wrapper: `--config <PATH>`, defaulting to `/etc/natsume-print-domjudge/config.toml`, containing the remote HTTPS `server_url`, restricted `token_file`, and optional deployment `ca_certificate`; see its [configuration and credentials](print-domjudge/README.md#deployment-owned-configuration-and-credentials).

The workstation Client and Server also use `/etc/natsume/trust/control-ca.crt` and `/etc/natsume/trust/local-origin-ca.crt`. Configuration and public certificates are `root:root`, mode `0644`, with parent directories mode `0755`. The Gateway hostname and CA files must match the paired deployment. See the Server's [TLS/Origin issuing material and bootstrap](../crates/natsume-server/README.md).

Server `bootstrap` creates or migrates the database schema, then initializes the first admin and Runtime Config in one business transaction. Service startup synchronizes the origin from the deployment configuration; edit the configuration and restart the Server to change the upstream. Package scripts do not initialize business data.

The packages do not own these deployment paths as Debian conffiles. Package installation, reinstallation, reconfiguration, removal and purge do not generate, rewrite, change permissions or delete them. Maintainer scripts initialize package users and directories, report missing inputs and reject existing empty/unreadable inputs. systemd skips service startup until the configuration and two CA paths exist; the processes validate their complete configuration when starting.

The Server Deb also contains `/usr/bin/natsume-server-setup` (0755). Maintainer scripts never invoke it. Only an administrator explicitly running this interactive [first-install tool](../crates/natsume-server-setup/README.md) authorizes it to generate/import materials and write deployment inputs; later changes remain manual. This is a deployment operation separate from package installation. Server dependency discovery scans both declared Server binaries with `dpkg-shlibdeps`.

Generic packages can be preinstalled without deployment inputs. Autoinstall later installs the complete Client configuration and certificates into the installed system before first boot. There are no debconf endpoint questions, endpoint environment overrides, deferral flag or configuration CLI commands. The deployer owns any later changes to configuration.

Identity is initialized only on the actual machine's first boot. Upgrades and recovery must preserve compatible program versions, deployment configuration and existing identity/Home state; see the [environment requirements](../docs/client-environment.zh-CN.md#维护要求). This release provides no pre-refactor migration.
