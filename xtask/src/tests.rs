use std::{error::Error as _, fs, io, process::Command};

use serde::Deserialize;
use snafu::{OptionExt as _, Snafu};
use tempfile::{TempDir, tempdir};

use crate::{
    Workspace,
    process::{RunError, Stdout, run},
    readiness::{Manifest, NotPrepared, ReadinessError, sha256},
    targets::{
        AssetName, PACKAGE_TARGETS, Platform, SelectionError, Target, changed_rust_arguments,
        packages_for, rust_arguments, selection, shared_rust_crates,
    },
};

#[derive(Debug, Snafu)]
enum TestError {
    #[snafu(context(false))]
    Fixture { source: io::Error },
    #[snafu(context(false))]
    Json { source: serde_json::Error },
    #[snafu(context(false))]
    Toml { source: toml::de::Error },
    #[snafu(context(false))]
    Selection { source: SelectionError },
    #[snafu(context(false))]
    Readiness { source: ReadinessError },
    #[snafu(context(false))]
    Preparation { source: NotPrepared },
    #[snafu(context(false))]
    Run { source: RunError },
    #[snafu(display("Expected failure for {case}"))]
    ExpectedFailure { case: &'static str },
    #[snafu(display("Fixture manifest is missing {asset}"))]
    MissingAsset { asset: AssetName },
}

#[test]
fn defaults_and_all_select_native_packages_in_order() -> Result<(), TestError> {
    use Target::{Client, PhotoClient, PrintClient, PrintDomjudge, Rust, Server, Web};

    assert_eq!(
        packages_for(Platform::Linux),
        [Server, Client, PrintDomjudge]
    );
    assert_eq!(packages_for(Platform::Windows), [PhotoClient, PrintClient]);
    for args in [&[][..], &["all"]] {
        assert_eq!(
            selection(args, Platform::Linux)?,
            [Rust, Web, Server, Client, PrintDomjudge]
        );
        assert_eq!(
            selection(args, Platform::Windows)?,
            [PhotoClient, PrintClient]
        );
    }
    Ok(())
}

#[test]
fn explicit_selection_preserves_order_and_rejects_invalid_targets() -> Result<(), TestError> {
    assert_eq!(
        selection(&["client", "shared", "client", "rust"], Platform::Linux)?,
        [Target::Client, Target::Shared, Target::Rust]
    );
    for args in [
        &["scripts"][..],
        &["all", "web"],
        &["print-client", "all"],
        &["rust", "unknown"],
    ] {
        assert!(
            matches!(
                selection(args, Platform::Linux),
                Err(SelectionError::InvalidSelection)
            ),
            "{args:?}"
        );
    }
    for (name, host, required) in [
        ("photo-client", Platform::Linux, Platform::Windows),
        ("print-client", Platform::Linux, Platform::Windows),
        ("client", Platform::Windows, Platform::Linux),
        ("server", Platform::Windows, Platform::Linux),
        ("print-domjudge", Platform::Windows, Platform::Linux),
    ] {
        let error = selection(&["rust", name], host)
            .err()
            .context(ExpectedFailureSnafu { case: name })?;
        assert_eq!(
            error.to_string(),
            format!("{name} requires {required}; host is {host}")
        );
    }
    Ok(())
}

#[test]
fn rust_checks_cover_the_workspace_on_both_hosts() {
    assert_eq!(rust_arguments(Platform::Linux), ["--workspace"]);
    assert_eq!(rust_arguments(Platform::Windows), ["--workspace"]);
}

#[test]
fn shared_crates_are_checked_outside_their_delivery_host() {
    assert_eq!(
        shared_rust_crates(Platform::Linux),
        [
            "natsume-photo-client",
            "natsume-photo-protocol",
            "natsume-print-client",
            "natsume-print-protocol",
        ]
    );
    assert_eq!(shared_rust_crates(Platform::Windows), Vec::<&str>::new());
    for name in ["natsume-workstation-protocol", "natsume-workstation-ipc"] {
        assert!(
            Target::Client
                .package()
                .is_some_and(|client| client.crates.contains(&name)),
            "{name}"
        );
    }
}

#[test]
fn each_workspace_crate_except_xtask_has_exactly_one_package_owner() -> Result<(), TestError> {
    #[derive(Deserialize)]
    struct Root {
        workspace: Members,
    }
    #[derive(Deserialize)]
    struct Members {
        members: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Manifest {
        package: Crate,
    }
    #[derive(Deserialize)]
    struct Crate {
        name: String,
    }

    let root = Workspace::discover().root;
    let manifest: Root = toml::from_str(&fs::read_to_string(root.join("Cargo.toml"))?)?;
    for member in manifest.workspace.members {
        if member == "xtask" {
            continue;
        }
        let manifest: Manifest =
            toml::from_str(&fs::read_to_string(root.join(member).join("Cargo.toml"))?)?;
        let name = manifest.package.name;
        let owners = PACKAGE_TARGETS
            .iter()
            .filter(|target| target.crates.contains(&name.as_str()));
        assert_eq!(owners.count(), 1, "{name}");
    }
    Ok(())
}

#[test]
fn zip_fingerprint_keeps_the_readme_after_the_build_inputs() -> Result<(), TestError> {
    let definition = serde_json::to_string(&Target::PrintClient.package())?;
    assert_eq!(
        definition,
        concat!(
            r#"{"platform":"windows","rustPlatforms":["linux","windows"],"format":"zip","#,
            r#""crates":["natsume-print-client","natsume-print-protocol"],"#,
            r#""binaries":["natsume-print-client"],"assets":[],"web":false,"#,
            r#""readme":"packaging/print-client/README.md"}"#,
        )
    );
    Ok(())
}

#[test]
fn changed_crates_are_sorted_deduplicated_and_filtered_by_host() {
    let files = [
        "crates/natsume-server/src/main.rs",
        "crates/natsume-print-protocol/src/lib.rs",
        "crates/natsume-photo-client/backend/Cargo.toml",
        "crates/natsume-print-protocol/Cargo.toml",
        "crates/natsume-server/src/lib.rs",
    ];
    assert_eq!(
        changed_rust_arguments(&files, Platform::Linux),
        [
            "-p",
            "natsume-photo-client",
            "-p",
            "natsume-print-protocol",
            "-p",
            "natsume-server"
        ]
    );
    assert_eq!(
        changed_rust_arguments(&files, Platform::Windows),
        ["-p", "natsume-photo-client", "-p", "natsume-print-protocol"]
    );
    assert_eq!(
        changed_rust_arguments(&files[..1], Platform::Windows),
        Vec::<&str>::new()
    );
    assert_eq!(
        changed_rust_arguments(&[], Platform::Linux),
        Vec::<&str>::new()
    );
}

#[test]
fn xtask_paths_select_the_build_crate_on_both_hosts() {
    for platform in [Platform::Linux, Platform::Windows] {
        assert_eq!(
            changed_rust_arguments(&["xtask/Cargo.toml", r"xtask\tests\build.rs"], platform),
            ["-p", "xtask"]
        );
        assert_eq!(
            changed_rust_arguments(
                &[
                    "xtask/src/targets.rs",
                    "crates/natsume-print-protocol/src/lib.rs"
                ],
                platform
            ),
            ["-p", "natsume-print-protocol", "-p", "xtask"]
        );
    }
}

#[test]
fn non_crate_changes_require_workspace_arguments() {
    for file in [
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        "README.md",
    ] {
        for platform in [Platform::Linux, Platform::Windows] {
            assert_eq!(
                changed_rust_arguments(
                    &["crates/natsume-photo-client/backend/src/lib.rs", file],
                    platform
                ),
                rust_arguments(platform),
                "{file} on {platform}"
            );
        }
    }
}

const INPUTS: &[(&str, &[Target])] = &[
    ("Cargo.toml", &[Target::Rust]),
    ("Cargo.lock", &[Target::Rust]),
    ("rust-toolchain.toml", &[Target::Rust]),
    ("crates/example/Cargo.toml", &[Target::Rust]),
    ("xtask/Cargo.toml", &[Target::Rust]),
    ("web/package.json", &[Target::Web]),
    ("web/pnpm-lock.yaml", &[Target::Web]),
    ("web/pnpm-workspace.yaml", &[Target::Web]),
    ("web/.node-version", &[Target::Web]),
    (
        "packaging/print-domjudge/template.typ",
        &[Target::PrintDomjudge],
    ),
];

const MANIFEST: &[u8] = include_bytes!("../../packaging/manifest.json");

fn fixture() -> Result<(TempDir, Workspace), TestError> {
    let directory = tempdir()?;
    let workspace = Workspace {
        root: directory.path().to_owned(),
    };
    for path in [
        "crates/example",
        "crates/no-manifest",
        "web",
        "xtask",
        "packaging/print-domjudge",
    ] {
        fs::create_dir_all(workspace.root.join(path))?;
    }
    for (path, _) in INPUTS {
        fs::write(workspace.root.join(path), "original")?;
    }
    fs::write(workspace.root.join("packaging/manifest.json"), MANIFEST)?;
    workspace.record_prepared(&Target::ALL)?;
    workspace.require_prepared(&Target::ALL)?;
    Ok((directory, workspace))
}

fn stale_targets(workspace: &Workspace) -> Vec<Target> {
    Target::ALL
        .into_iter()
        .filter(|&target| workspace.require_prepared(&[target]).is_err())
        .collect()
}

#[test]
fn changed_files_invalidate_only_their_consumers() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    for &(file, expected) in INPUTS {
        let path = workspace.root.join(file);
        fs::write(&path, "changed")?;
        assert_eq!(stale_targets(&workspace), expected, "{file}");
        fs::write(path, "original")?;
    }
    fs::write(workspace.root.join("crates/no-manifest/Cargo.toml"), "new")?;
    assert_eq!(stale_targets(&workspace), [Target::Rust]);
    workspace.record_prepared(&[Target::Rust])?;
    workspace.require_prepared(&Target::ALL)?;
    Ok(())
}

#[test]
fn changed_assets_invalidate_only_their_consumers() -> Result<(), TestError> {
    use Target::{Client, PrintDomjudge, Rust, Server};

    let (_directory, workspace) = fixture()?;
    let skia: &[Target] = if cfg!(target_os = "linux") {
        &[Rust, Client]
    } else {
        &[Client]
    };
    let cases: &[(AssetName, &[Target])] = &[
        (AssetName::Typst, &[PrintDomjudge]),
        (AssetName::Font, &[PrintDomjudge]),
        (AssetName::FontLicense, &[PrintDomjudge]),
        (AssetName::Caddy, &[Client]),
        (AssetName::Nfpm, &[Server, Client, PrintDomjudge]),
        (AssetName::Skia, skia),
    ];
    let path = workspace.root.join("packaging/manifest.json");
    for &(asset, expected) in cases {
        let mut manifest: Manifest = serde_json::from_slice(MANIFEST)?;
        manifest
            .get_mut(&asset)
            .context(MissingAssetSnafu { asset })?
            .sha256 = "changed".to_owned();
        fs::write(&path, serde_json::to_vec(&manifest)?)?;
        assert_eq!(stale_targets(&workspace), expected, "{asset}");
    }
    Ok(())
}

#[test]
fn missing_markers_and_inputs_report_the_required_prepare_command() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let marker = workspace.ready_path(Target::Web);
    for missing in [marker, workspace.root.join("web/package.json")] {
        let original = fs::read(&missing)?;
        fs::remove_file(&missing)?;
        let error = workspace
            .require_prepared(&[Target::Shared, Target::Web])
            .err()
            .context(ExpectedFailureSnafu {
                case: "missing preparation",
            })?;
        assert_eq!(
            error.to_string(),
            "Run cargo xtask prepare web before this task (inputs are missing or changed)."
        );
        let cause = error
            .source()
            .and_then(|source| source.downcast_ref::<ReadinessError>());
        assert!(
            matches!(cause, Some(ReadinessError::Read { path, source })
            if path == &missing && source.kind() == io::ErrorKind::NotFound),
            "{error:?}"
        );
        fs::write(missing, original)?;
    }
    Ok(())
}

#[test]
fn sha256_streams_multiple_buffers() -> Result<(), TestError> {
    let directory = tempdir()?;
    let path = directory.path().join("million-a");
    fs::write(&path, vec![b'a'; 1_000_000])?;
    assert_eq!(
        sha256(&path)?,
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
    Ok(())
}

#[test]
fn missing_command_reports_tool_working_directory_and_path() -> Result<(), TestError> {
    let tool = "natsume-missing-tool-fixture";
    let error = run(&mut Command::new(tool), Stdout::Stream)
        .err()
        .context(ExpectedFailureSnafu { case: tool })?;
    let message = error.to_string();
    assert!(matches!(error, RunError::CommandNotFound { .. }));
    assert!(error.source().is_some());
    assert!(message.contains(&format!("Command not found: {tool}")));
    assert!(message.contains("PATH"));
    assert!(message.contains(&format!(
        "Working directory: {}",
        Workspace::discover().root.display()
    )));
    Ok(())
}

#[test]
fn nonzero_exit_reports_status_invocation_and_working_directory() -> Result<(), TestError> {
    let directory = tempdir()?;
    #[cfg(unix)]
    let (tool, args) = ("sh", &["-c", "exit 23"][..]);
    #[cfg(windows)]
    let (tool, args) = ("cmd.exe", &["/d", "/c", "exit 23"][..]);
    let error = run(
        Command::new(tool).args(args).current_dir(directory.path()),
        Stdout::Stream,
    )
    .err()
    .context(ExpectedFailureSnafu { case: "exit 23" })?;
    assert_eq!(
        error.to_string(),
        format!(
            "Command failed (exit 23): {tool} {}\nWorking directory: {}\nSee the command output above for details.",
            args.join(" "),
            directory.path().display()
        )
    );
    Ok(())
}

#[test]
fn spawn_failure_preserves_the_io_error() -> Result<(), TestError> {
    let error = run(
        Command::new(std::env::current_exe()?)
            .arg("line\nbreak")
            .arg("invalid\0argument"),
        Stdout::Capture,
    )
    .err()
    .context(ExpectedFailureSnafu {
        case: "invalid argument",
    })?;
    assert!(matches!(error, RunError::Spawn { .. }), "{error}");
    assert!(error.source().is_some());
    assert!(error.to_string().contains(r"line\nbreak"), "{error:?}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn capture_uses_the_supplied_path_directory_and_offline_environment() -> Result<(), TestError> {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = tempdir()?;
    let script = directory.path().join("xtask-fixture");
    fs::write(
        &script,
        r#"#!/bin/sh
test -f xtask-fixture || exit 1
if read -r input; then exit 2; fi
printf '%s %s %s' "$CARGO_NET_OFFLINE" "$COREPACK_ENABLE_NETWORK" "$npm_config_offline"
"#,
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
    let output = run(
        Command::new("xtask-fixture")
            .current_dir(directory.path())
            .env("PATH", directory.path())
            .envs(crate::process::OFFLINE),
        Stdout::Capture,
    )?;
    assert_eq!(output, "true 0 true");
    Ok(())
}
