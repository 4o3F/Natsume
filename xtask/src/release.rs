//! Derive release versions from a Git tag and verify every package before publication.

use std::{
    env,
    fs::OpenOptions,
    io::Write as _,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;
use snafu::{OptionExt as _, ResultExt as _, Snafu, ensure};

use crate::{
    package::{portable_version, write_checksums},
    process::{RunError, Stdout, run},
    readiness::{ReadinessError, WriteSnafu},
    targets::{PACKAGE_TARGETS, PackageFormat},
};

/// A required input, package check or release command failed.
#[derive(Debug, Snafu)]
pub enum ReleaseError {
    #[snafu(display("Missing release input: {name}"))]
    MissingInput { name: String },
    #[snafu(display(
        "Expected vMAJOR.MINOR.PATCH or vMAJOR.MINOR.PATCH-prerelease without leading zeroes"
    ))]
    Tag,
    #[snafu(display("Release {name} does not match the tag"))]
    Mismatch { name: &'static str },
    #[snafu(display("Debian {field} mismatch: {asset}"))]
    Debian { field: &'static str, asset: String },
    #[snafu(display("Could not parse package.json in {asset}"))]
    Metadata {
        asset: String,
        source: serde_json::Error,
    },
    #[snafu(display("Windows package metadata mismatch: {asset}"))]
    Windows { asset: String },
    #[snafu(transparent)]
    Readiness { source: ReadinessError },
    #[snafu(transparent)]
    Command { source: RunError },
}

fn required(name: &str) -> Result<String, ReleaseError> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string_lossy().into_owned())
        .context(MissingInputSnafu { name })
}

struct Versions<'a> {
    package: String,
    release: &'a str,
    prerelease: bool,
}

impl<'a> Versions<'a> {
    fn from_tag(tag: &'a str) -> Result<Self, ReleaseError> {
        let release = tag.strip_prefix('v').context(TagSnafu)?;
        ensure!(
            !release.contains('+') && portable_version(release),
            TagSnafu
        );
        Ok(Self {
            package: release.replacen('-', "~", 1),
            release,
            prerelease: release.contains('-'),
        })
    }

    fn fields(&self) -> [(&'static str, &str); 3] {
        [
            ("package_version", &self.package),
            ("release_version", self.release),
            ("prerelease", if self.prerelease { "true" } else { "false" }),
        ]
    }
}

/// Appends validated version fields to the GitHub Actions step output.
///
/// # Errors
/// Rejects missing inputs and invalid tags before opening the output file.
pub fn version() -> Result<(), ReleaseError> {
    let tag = required("RELEASE_TAG")?;
    let versions = Versions::from_tag(&tag)?;
    let path = PathBuf::from(required("GITHUB_OUTPUT")?);
    let values = versions
        .fields()
        .map(|(key, value)| format!("{key}={value}\n"))
        .concat();
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut output| output.write_all(values.as_bytes()))
        .context(WriteSnafu { path })?;
    Ok(())
}

fn debian(directory: &Path, name: &str, version: &str) -> Result<String, ReleaseError> {
    let asset = format!("{name}_{version}_amd64.deb");
    for (field, expected) in [
        ("Package", name),
        ("Version", version),
        ("Architecture", "amd64"),
    ] {
        let actual = run(
            Command::new("dpkg-deb")
                .current_dir(directory)
                .args(["--field", &asset, field]),
            Stdout::Capture,
        )?;
        ensure!(
            actual.trim() == expected,
            DebianSnafu {
                field,
                asset: &asset
            }
        );
    }
    Ok(asset)
}

fn windows(directory: &Path, name: &str, version: &str) -> Result<String, ReleaseError> {
    let asset = format!("{name}_{version}_windows_amd64.zip");
    run(
        Command::new("unzip")
            .current_dir(directory)
            .args(["-t", &asset]),
        Stdout::Stream,
    )?;
    let text = run(
        Command::new("unzip")
            .current_dir(directory)
            .args(["-p", &asset, "package.json"]),
        Stdout::Capture,
    )?;
    let metadata: Value = serde_json::from_str(&text).context(MetadataSnafu { asset: &asset })?;
    ensure!(
        metadata["name"] == name
            && metadata["version"] == version
            && metadata["platform"] == "windows"
            && metadata["architecture"] == "amd64",
        WindowsSnafu { asset: &asset }
    );
    Ok(asset)
}

/// Verifies all declared packages, writes SHA256SUMS and creates the release.
///
/// # Errors
/// Reports inconsistent version inputs, invalid artifacts, I/O failures and failed commands.
pub fn publish(directory: &Path) -> Result<(), ReleaseError> {
    let tag = required("RELEASE_TAG")?;
    let versions = Versions::from_tag(&tag)?;
    for (name, value) in versions.fields() {
        ensure!(
            required(&name.to_ascii_uppercase())? == value,
            MismatchSnafu { name }
        );
    }
    let mut assets = Vec::new();
    for package in PACKAGE_TARGETS {
        let name = format!("natsume-{}", package.target);
        assets.push(match package.format {
            PackageFormat::Deb => debian(directory, &name, &versions.package)?,
            PackageFormat::Zip { .. } => windows(directory, &name, versions.release)?,
        });
    }
    write_checksums(directory, &assets)?;
    let mut command = Command::new("gh");
    command
        .current_dir(directory)
        .args(["release", "create", &tag])
        .args(assets)
        .args([
            "SHA256SUMS",
            "--verify-tag",
            "--generate-notes",
            "--title",
            &tag,
        ]);
    if versions.prerelease {
        command.args(["--prerelease", "--latest=false"]);
    }
    run(&mut command, Stdout::Stream)?;
    Ok(())
}
