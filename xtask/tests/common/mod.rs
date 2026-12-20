//! Private workspace, pinned asset fixtures and child process helpers for CLI tests.

use std::{fs, io, os::unix::fs::PermissionsExt as _, path::Path, process::Command};

use snafu::Snafu;
use tempfile::{TempDir, tempdir};
use xtask::{
    Workspace,
    assets::AssetError,
    readiness::{Manifest, NotPrepared, ReadinessError, sha256},
    targets::AssetName,
};

#[derive(Debug, Snafu)]
pub enum TestError {
    #[snafu(context(false))]
    Fixture { source: io::Error },
    #[snafu(context(false))]
    Json { source: serde_json::Error },
    #[snafu(context(false))]
    Yaml {
        source: serde_saphyr::DeserializeError,
    },
    #[snafu(context(false))]
    Readiness { source: ReadinessError },
    #[snafu(context(false))]
    NotReady { source: NotPrepared },
    #[snafu(context(false))]
    Asset { source: AssetError },
}

pub fn script(root: &Path, name: &str, body: &str) -> Result<(), TestError> {
    let path = root.join("bin").join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

pub fn fixture() -> Result<(TempDir, Workspace), TestError> {
    let directory = tempdir()?;
    let root = directory.path();
    for path in [
        "crates/example",
        "web",
        "xtask",
        "packaging/print-domjudge",
        "remote",
        "bin",
    ] {
        fs::create_dir_all(root.join(path))?;
    }
    for file in [
        "Cargo.toml",
        "xtask/Cargo.toml",
        "crates/example/Cargo.toml",
        "rust-toolchain.toml",
        "web/package.json",
        "web/pnpm-lock.yaml",
        "web/pnpm-workspace.yaml",
        "web/.node-version",
        "packaging/print-domjudge/template.typ",
    ] {
        fs::write(root.join(file), "fixture")?;
    }
    fs::write(
        root.join("Cargo.lock"),
        "name = \"skia-bindings\"\nversion = \"1.0\"",
    )?;
    let mut manifest: Manifest =
        serde_json::from_slice(include_bytes!("../../../packaging/manifest.json"))?;
    for (name, asset) in &mut manifest {
        let file = root.join("remote").join(name.to_string());
        fs::write(&file, name.to_string())?;
        asset.url = format!("https://assets.invalid/{name}");
        asset.filename = format!("renamed-{name}");
        asset.sha256 = sha256(&file)?;
        if *name == AssetName::Skia {
            asset.version = Some("1.0".to_owned());
        }
        if asset.binary_sha256.is_some() {
            asset.binary_sha256 = Some(asset.sha256.clone());
        }
    }
    fs::write(
        root.join("packaging/manifest.json"),
        serde_json::to_vec(&manifest)?,
    )?;
    let workspace = Workspace {
        root: root.to_owned(),
    };
    Ok((directory, workspace))
}

pub fn command(workspace: &Workspace, task: &str, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command
        .arg(task)
        .args(args)
        .current_dir(workspace.root.join("bin"))
        .env("NATSUME_XTASK_ROOT", &workspace.root)
        .env(
            "PATH",
            format!("{}/bin:/usr/bin:/bin", workspace.root.display()),
        )
        .env_remove("ARCH")
        .env_remove("RUST_RELEASE_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("NATSUME_PACKAGE_OUTPUT")
        .env_remove("VERSION");
    command
}

pub fn run(command: &mut Command, expected_code: i32) -> Result<String, TestError> {
    let output = command.output()?;
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(expected_code), "{log}");
    assert!(output.stdout.is_empty(), "{output:?}");
    Ok(log)
}
