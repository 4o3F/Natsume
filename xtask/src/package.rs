//! Package the release binaries and assets prepared for the native host.

mod windows;

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use snafu::{OptionExt as _, ResultExt as _, Snafu, ensure};

use crate::{
    Workspace,
    assets::{self, AssetError},
    build::temporary_directory,
    display_value,
    process::{RunError, Stdout, run},
    readiness::{NotPrepared, ReadSnafu, ReadinessError, WriteSnafu, sha256},
    targets::{self, PackageDefinition, PackageFormat, Platform, SelectionError, Target},
};

/// Package selection, input validation, staging or archive creation failed.
#[derive(Debug, Snafu)]
pub enum PackageError {
    #[snafu(transparent)]
    Selection { source: SelectionError },
    #[snafu(transparent)]
    NotPrepared { source: NotPrepared },
    #[snafu(transparent)]
    Readiness { source: ReadinessError },
    #[snafu(transparent)]
    Asset { source: AssetError },
    #[snafu(transparent)]
    Command { source: RunError },
    #[snafu(display("Packaging is not supported on {}", env::consts::OS))]
    UnsupportedHost,
    #[snafu(display("Expected {names} or all"))]
    ExpectedPackages { names: String },
    #[snafu(display("Package on native amd64; cross packaging is not supported"))]
    Architecture,
    #[snafu(display("RUST_RELEASE_DIR must not be empty"))]
    EmptyReleaseDirectory,
    #[snafu(display("Could not parse Cargo.toml"))]
    Manifest { source: toml::de::Error },
    #[snafu(display("Missing workspace.package.version in Cargo.toml"))]
    MissingVersion,
    #[snafu(display("VERSION must be a nonempty Debian package version"))]
    DebianVersion,
    #[snafu(display("Windows ZIP versions must be SemVer, not Debian versions"))]
    WindowsVersion,
    #[snafu(display("Could not parse packaging/{target}/nfpm.yaml"))]
    Config {
        target: Target,
        source: serde_saphyr::DeserializeError,
    },
    #[snafu(display("Could not render the nFPM configuration for {target}"))]
    Render {
        target: Target,
        source: serde_saphyr::SerializeError,
    },
    #[snafu(display("Unknown package input: {name}"))]
    UnknownInput { name: String },
    #[snafu(display("Unexpected dpkg-shlibdeps output"))]
    Shlibdeps,
    #[snafu(transparent)]
    Windows { source: windows::WindowsError },
}

struct Package<'a> {
    workspace: &'a Workspace,
    release: PathBuf,
    output: PathBuf,
    version: String,
}

fn package_version(
    workspace: &Workspace,
    platform: Platform,
    ci: bool,
    version: Option<String>,
) -> Result<String, PackageError> {
    let path = workspace.root.join("Cargo.toml");
    let text = fs::read_to_string(&path).context(ReadSnafu { path })?;
    let manifest: toml::Table = toml::from_str(&text).context(ManifestSnafu)?;
    let version = if let Some(value) =
        version.or_else(|| env::var_os("VERSION").map(|value| value.to_string_lossy().into_owned()))
    {
        value
    } else {
        let base = manifest
            .get("workspace")
            .and_then(|table| table.get("package"))
            .and_then(|table| table.get("version"))
            .and_then(toml::Value::as_str)
            .context(MissingVersionSnafu)?;
        match (platform, ci) {
            (_, false) => base.to_owned(),
            (Platform::Linux, true) => format!("{base}~ci1"),
            (Platform::Windows, true) => format!("{base}-ci.1"),
        }
    };
    match platform {
        Platform::Linux => ensure!(
            version.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".+:~-".contains(&byte)),
            DebianVersionSnafu
        ),
        Platform::Windows => ensure!(portable_version(&version), WindowsVersionSnafu),
    }
    Ok(version)
}

// Validate the spelling without imposing an integer size limit on version components.
pub(crate) fn portable_version(version: &str) -> bool {
    fn identifiers(text: &str, prerelease: bool) -> bool {
        text.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !(prerelease
                    && part.len() > 1
                    && part.starts_with('0')
                    && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
    }

    let version = match version.split_once('+') {
        Some((version, build)) if identifiers(build, false) => version,
        Some(_) => return false,
        None => version,
    };
    let core = match version.split_once('-') {
        Some((core, pre)) if identifiers(pre, true) => core,
        Some(_) => return false,
        None => version,
    };
    let mut parts = core.split('.');
    parts.clone().count() == 3
        && parts.all(|part| {
            !part.is_empty()
                && (part == "0" || !part.starts_with('0'))
                && part.bytes().all(|byte| byte.is_ascii_digit())
        })
}

pub(crate) fn write_checksums(directory: &Path, files: &[String]) -> Result<(), ReadinessError> {
    let mut checksums = String::new();
    for name in files {
        checksums.push_str(&sha256(&directory.join(name))?);
        checksums.push_str("  ");
        checksums.push_str(name);
        checksums.push('\n');
    }
    let path = directory.join("SHA256SUMS");
    fs::write(&path, checksums).context(WriteSnafu { path })
}

// Resolve dot segments before passing paths to tools, even for directories yet to be created.
fn resolve(root: &Path, input: OsString) -> PathBuf {
    let mut path = PathBuf::new();
    for component in root.join(input).components() {
        if component == Component::ParentDir {
            path.pop();
        } else {
            path.push(component);
        }
    }
    path
}

/// Packages selected native targets in declaration or explicit argument order.
///
/// # Errors
/// Rejects unsupported targets, stale preparation, invalid versions and failed tools.
pub fn package(
    workspace: &Workspace,
    args: &[&str],
    ci: bool,
    version: Option<String>,
    output: Option<OsString>,
) -> Result<(), PackageError> {
    let platform = Platform::host().context(UnsupportedHostSnafu)?;
    let requested = targets::selection(args, platform)?;
    let packages: Vec<_> = requested
        .iter()
        .filter_map(|target| target.package())
        .collect();
    ensure!(
        !packages.is_empty() && (matches!(args, [] | ["all"]) || packages.len() == requested.len()),
        ExpectedPackagesSnafu {
            names: targets::packages_for(platform)
                .into_iter()
                .map(Target::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    ensure!(
        env::consts::ARCH == "x86_64" && env::var_os("ARCH").is_none_or(|arch| arch == "amd64"),
        ArchitectureSnafu
    );
    for package in &packages {
        workspace.require_prepared(&[package.target])?;
    }
    let version = package_version(workspace, platform, ci, version)?;
    let release = match env::var_os("RUST_RELEASE_DIR") {
        Some(dir) => {
            ensure!(!dir.is_empty(), EmptyReleaseDirectorySnafu);
            resolve(&workspace.root, dir)
        }
        None => resolve(
            &workspace.root,
            env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()),
        )
        .join("release"),
    };
    let output = resolve(
        &workspace.root,
        output
            .or_else(|| env::var_os("NATSUME_PACKAGE_OUTPUT"))
            .unwrap_or_else(|| "dist/packages".into()),
    );
    fs::create_dir_all(&output).context(WriteSnafu { path: &output })?;
    let package = Package {
        workspace,
        release,
        output,
        version,
    };
    for definition in packages {
        match definition.format {
            PackageFormat::Deb => package.debian(definition)?,
            PackageFormat::Zip { readme } => windows::package(&package, definition, readme)?,
        }
    }
    tracing::info!(
        "Packages: {} (version {})",
        display_value(package.output.as_os_str()),
        package.version
    );
    Ok(())
}

#[derive(Deserialize, Serialize)]
struct Config {
    arch: String,
    version: String,
    contents: Vec<Content>,
    #[serde(skip_serializing_if = "Option::is_none")]
    depends: Option<Vec<String>>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Deserialize, Serialize)]
struct Content {
    src: String,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

impl Package<'_> {
    fn expand(&self, src: &str) -> Result<String, PackageError> {
        let mut result = String::new();
        let mut rest = src;
        while let Some((before, after)) = rest.split_once("${") {
            result.push_str(before);
            let Some((name, suffix)) = after.split_once('}').filter(|(name, _)| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
            }) else {
                result.push_str("${");
                rest = after;
                continue;
            };
            match name {
                "ARCH" => result.push_str("amd64"),
                "VERSION" => result.push_str(&self.version),
                "RUST_RELEASE_DIR" => result.push_str(&self.release.to_string_lossy()),
                _ => {
                    let path = match name {
                        "CADDY_BIN" => self.workspace.work().join("tools/caddy"),
                        "CLIENT_LICENSES" => self.workspace.work().join("licenses/client"),
                        "AUTHOR_AVATAR_FILE" => self.workspace.work().join("author-avatar.png"),
                        "WRAPPER_BIN" => self.release.join("natsume-print-domjudge"),
                        "RUNTIME_ASSETS" => self.workspace.runtime(),
                        _ => return UnknownInputSnafu { name }.fail(),
                    };
                    result.push_str(&path.to_string_lossy());
                }
            }
            rest = suffix;
        }
        result.push_str(rest);
        Ok(result)
    }

    fn dependencies(&self, definition: &PackageDefinition) -> Result<Vec<String>, PackageError> {
        let directory = temporary_directory(self.workspace, "shlibdeps-")?;
        let root = directory.path();
        let control = root.join("debian/control");
        let metadata = root.join("debian/natsume-print-domjudge/DEBIAN");
        fs::create_dir_all(&metadata).context(WriteSnafu { path: metadata })?;
        fs::write(&control, concat!(
            "Source: natsume-print-domjudge\nSection: utils\nPriority: optional\nMaintainer: Natsume Project\n\n",
            "Package: natsume-print-domjudge\nArchitecture: amd64\nDescription: DOMjudge wrapper\n",
        )).context(WriteSnafu { path: control })?;
        let mut command = Command::new("dpkg-shlibdeps");
        command.current_dir(root).arg("-O");
        let mut stage = |name: &str, source: &Path| -> Result<(), PackageError> {
            let relative = format!("debian/natsume-print-domjudge/usr/bin/{name}");
            let staged = root.join(&relative);
            assets::copy(source, &staged)?;
            #[cfg(unix)]
            assets::set_mode(&staged, 0o755)?;
            command.arg("-e").arg(relative);
            Ok(())
        };
        for name in definition.binaries {
            stage(name, &self.release.join(name))?;
        }
        if definition.target == Target::PrintDomjudge {
            stage("typst", &self.workspace.runtime().join("typst"))?;
        }
        let output = run(&mut command, Stdout::Capture)?;
        Ok(output
            .strip_prefix("shlibs:Depends=")
            .context(ShlibdepsSnafu)?
            .trim()
            .split(", ")
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect())
    }

    fn debian(&self, definition: &PackageDefinition) -> Result<(), PackageError> {
        let target = definition.target;
        let path = self
            .workspace
            .root
            .join(format!("packaging/{target}/nfpm.yaml"));
        let text = fs::read_to_string(&path).context(ReadSnafu { path })?;
        let mut config: Config = serde_saphyr::from_str(&text).context(ConfigSnafu { target })?;
        "amd64".clone_into(&mut config.arch);
        config.version.clone_from(&self.version);
        for content in &mut config.contents {
            content.src = self.expand(&content.src)?;
        }
        if matches!(target, Target::Server | Target::PrintDomjudge) {
            config
                .depends
                .get_or_insert_default()
                .extend(self.dependencies(definition)?);
        }
        let directory = temporary_directory(self.workspace, "nfpm-")?;
        let path = directory.path().join("nfpm.yaml");
        let yaml = serde_saphyr::to_string(&config).context(RenderSnafu { target })?;
        fs::write(&path, yaml).context(WriteSnafu { path: &path })?;
        run(
            Command::new(self.workspace.work().join("tools/nfpm"))
                .current_dir(&self.workspace.root)
                .args(["package", "--packager", "deb", "--config"])
                .arg(path)
                .arg("--target")
                .arg(self.output.join("")),
            Stdout::Stream,
        )?;
        Ok(())
    }
}
