//! Stage only declared Windows inputs and verify the ZIP before publication.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Serialize;
use snafu::{ResultExt as _, Snafu, ensure};
use tempfile::Builder;

use super::{Package, write_checksums};
use crate::{
    assets::{self, AssetError},
    display_value,
    process::{RunError, Stdout, run},
    readiness::{ReadSnafu, ReadinessError, WriteSnafu, sha256},
    targets::PackageDefinition,
};

#[derive(Debug, Snafu)]
pub enum WindowsError {
    #[snafu(transparent)]
    Readiness { source: ReadinessError },
    #[snafu(transparent)]
    Asset { source: AssetError },
    #[snafu(transparent)]
    Command { source: RunError },
    #[snafu(display("Expected a regular package input: {}", display_value(path.as_os_str())))]
    InvalidInput { path: PathBuf },
    #[snafu(display("Expected a Windows amd64 PE executable: {}", display_value(path.as_os_str())))]
    InvalidExecutable { path: PathBuf },
    #[snafu(display("Could not serialize package.json"))]
    Metadata { source: serde_json::Error },
    #[snafu(display("Windows ZIP round-trip changed the file list"))]
    FileList,
    #[snafu(display("Windows ZIP round-trip changed {}", display_value(name)))]
    Changed { name: OsString },
}

fn amd64_pe(bytes: &[u8]) -> bool {
    let Some(offset) = bytes
        .get(0x3c..0x40)
        .and_then(|value| value.try_into().ok())
    else {
        return false;
    };
    let pe = u32::from_le_bytes(offset) as usize;
    let Some(header) = bytes.get(pe..) else {
        return false;
    };
    bytes.starts_with(b"MZ")
        && pe >= 64
        && header.starts_with(b"PE\0\0\x64\x86")
        && header.get(24..26) == Some(&[0x0b, 0x02])
}

fn copy_file(source: &Path, destination: &Path) -> Result<(), WindowsError> {
    ensure!(
        fs::symlink_metadata(source)
            .context(ReadSnafu { path: source })?
            .is_file(),
        InvalidInputSnafu { path: source }
    );
    assets::copy(source, destination)?;
    Ok(())
}

#[derive(Serialize)]
struct Metadata<'a> {
    name: String,
    version: &'a str,
    platform: &'static str,
    architecture: &'static str,
    binaries: Vec<String>,
}

fn stage(
    package: &Package<'_>,
    definition: &PackageDefinition,
    readme: &str,
    directory: &Path,
) -> Result<(), WindowsError> {
    let metadata = Metadata {
        name: format!("natsume-{}", definition.target),
        version: &package.version,
        platform: "windows",
        architecture: "amd64",
        binaries: definition
            .binaries
            .iter()
            .map(|name| format!("{name}.exe"))
            .collect(),
    };
    for name in &metadata.binaries {
        let source = package.release.join(name);
        let staged = directory.join(name);
        copy_file(&source, &staged)?;
        let bytes = fs::read(&staged).context(ReadSnafu { path: staged })?;
        ensure!(amd64_pe(&bytes), InvalidExecutableSnafu { path: source });
    }
    let root = &package.workspace.root;
    copy_file(&root.join("LICENSE"), &directory.join("LICENSE"))?;
    copy_file(&root.join(readme), &directory.join("README.md"))?;
    let path = directory.join("package.json");
    let mut json = serde_json::to_string_pretty(&metadata).context(MetadataSnafu)?;
    json.push('\n');
    fs::write(&path, json).context(WriteSnafu { path })?;
    let mut files = metadata.binaries;
    files.extend(["LICENSE", "README.md", "package.json"].map(str::to_owned));
    files.sort_unstable();
    write_checksums(directory, &files)?;
    Ok(())
}

fn entries(path: &Path) -> Result<Vec<OsString>, ReadinessError> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path).context(ReadSnafu { path })? {
        names.push(entry.context(ReadSnafu { path })?.file_name());
    }
    names.sort_unstable();
    Ok(names)
}

fn verify(source: &Path, restored: &Path) -> Result<(), WindowsError> {
    let expected = entries(source)?;
    ensure!(expected == entries(restored)?, FileListSnafu);
    for name in expected {
        ensure!(
            sha256(&source.join(&name))? == sha256(&restored.join(&name))?,
            ChangedSnafu { name }
        );
    }
    Ok(())
}

pub(super) fn package(
    package: &Package<'_>,
    definition: &PackageDefinition,
    readme: &str,
) -> Result<(), WindowsError> {
    let temporary = Builder::new()
        .prefix(".windows-")
        .tempdir_in(&package.output)
        .context(WriteSnafu {
            path: &package.output,
        })?;
    let source = temporary.path().join("contents");
    let archive = temporary.path().join("package.zip");
    let restored = temporary.path().join("verified");
    stage(package, definition, readme, &source)?;
    run(
        Command::new("pwsh")
            .current_dir(package.workspace.work())
            .args(["-NoProfile", "-NonInteractive", "-Command", concat!(
                "$ErrorActionPreference = 'Stop'; ",
                "Add-Type -AssemblyName System.IO.Compression.FileSystem; ",
                "[IO.Compression.ZipFile]::CreateFromDirectory($env:NATSUME_ZIP_SOURCE, $env:NATSUME_ZIP_OUTPUT); ",
                "[IO.Compression.ZipFile]::ExtractToDirectory($env:NATSUME_ZIP_OUTPUT, $env:NATSUME_ZIP_VERIFY)"
            )])
            .env("NATSUME_ZIP_SOURCE", &source)
            .env("NATSUME_ZIP_OUTPUT", &archive)
            .env("NATSUME_ZIP_VERIFY", &restored),
        Stdout::Stream,
    )?;
    verify(&source, &restored)?;
    let path = package.output.join(format!(
        "natsume-{}_{}_windows_amd64.zip",
        definition.target, package.version
    ));
    fs::rename(archive, &path).context(WriteSnafu { path })?;
    Ok(())
}

#[cfg(test)]
mod tests;
