//! Delivery packages, host restrictions and Cargo package selection.

use std::{collections::BTreeSet, fmt};

use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap as _};
use snafu::{OptionExt as _, Snafu, ensure};

/// Host operating systems supported by the build.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Linux,
    Windows,
}

impl Platform {
    pub(crate) fn host() -> Option<Self> {
        match std::env::consts::OS {
            "linux" => Some(Self::Linux),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
        })
    }
}

/// A task target with its own preparation marker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Rust,
    Shared,
    Web,
    Server,
    Client,
    PrintDomjudge,
    PhotoClient,
    PrintClient,
}

impl Target {
    /// All accepted targets, in command-line help order.
    pub const ALL: [Self; 8] = [
        Self::Rust,
        Self::Shared,
        Self::Web,
        Self::Server,
        Self::Client,
        Self::PrintDomjudge,
        Self::PhotoClient,
        Self::PrintClient,
    ];

    /// The name used in command arguments and marker filenames.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Shared => "shared",
            Self::Web => "web",
            Self::Server => "server",
            Self::Client => "client",
            Self::PrintDomjudge => "print-domjudge",
            Self::PhotoClient => "photo-client",
            Self::PrintClient => "print-client",
        }
    }

    /// Returns the delivery definition for package targets.
    #[must_use]
    pub fn package(self) -> Option<&'static PackageDefinition> {
        PACKAGE_TARGETS
            .iter()
            .find(|package| package.target == self)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Keys in `packaging/manifest.json`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetName {
    Nfpm,
    Caddy,
    Skia,
    Typst,
    Font,
    FontLicense,
}

impl fmt::Display for AssetName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Nfpm => "nfpm",
            Self::Caddy => "caddy",
            Self::Skia => "skia",
            Self::Typst => "typst",
            Self::Font => "font",
            Self::FontLicense => "font_license",
        })
    }
}

/// Portable archives include a package-specific readme.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageFormat {
    Deb,
    Zip { readme: &'static str },
}

/// A package's delivery host, Rust coverage and build inputs.
#[derive(Clone, Copy, Debug)]
pub struct PackageDefinition {
    pub target: Target,
    pub platform: Platform,
    pub rust_platforms: &'static [Platform],
    pub format: PackageFormat,
    pub crates: &'static [&'static str],
    pub binaries: &'static [&'static str],
    pub assets: &'static [AssetName],
    pub web: bool,
}

// Fingerprints depend on the JSON field order, including the trailing readme for ZIPs.
impl Serialize for PackageDefinition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (format, readme) = match self.format {
            PackageFormat::Deb => ("deb", None),
            PackageFormat::Zip { readme } => ("zip", Some(readme)),
        };
        let mut package = serializer.serialize_map(None)?;
        package.serialize_entry("platform", &self.platform)?;
        package.serialize_entry("rustPlatforms", self.rust_platforms)?;
        package.serialize_entry("format", format)?;
        package.serialize_entry("crates", self.crates)?;
        package.serialize_entry("binaries", self.binaries)?;
        package.serialize_entry("assets", self.assets)?;
        package.serialize_entry("web", &self.web)?;
        if let Some(readme) = readme {
            package.serialize_entry("readme", readme)?;
        }
        package.end()
    }
}

/// Declaration order determines the order of packages in an implicit selection.
pub const PACKAGE_TARGETS: &[PackageDefinition] = &[
    PackageDefinition {
        target: Target::Server,
        platform: Platform::Linux,
        rust_platforms: &[Platform::Linux],
        format: PackageFormat::Deb,
        crates: &["natsume-server", "natsume-server-setup", "natsume-loadgen"],
        binaries: &["natsume-server", "natsume-server-setup"],
        assets: &[AssetName::Nfpm],
        web: true,
    },
    PackageDefinition {
        target: Target::Client,
        platform: Platform::Linux,
        rust_platforms: &[Platform::Linux],
        format: PackageFormat::Deb,
        crates: &[
            "natsume-workstation-daemon",
            "natsume-workstation-helper",
            "natsume-workstation-agent",
            "natsume-workstation-protocol",
            "natsume-workstation-ipc",
        ],
        binaries: &[
            "natsume-device-daemon",
            "natsume-privileged-helper",
            "natsume-session-agent",
        ],
        assets: &[AssetName::Nfpm, AssetName::Caddy, AssetName::Skia],
        web: false,
    },
    PackageDefinition {
        target: Target::PrintDomjudge,
        platform: Platform::Linux,
        rust_platforms: &[Platform::Linux],
        format: PackageFormat::Deb,
        crates: &["natsume-print-domjudge"],
        binaries: &["natsume-print-domjudge"],
        assets: &[
            AssetName::Nfpm,
            AssetName::Typst,
            AssetName::Font,
            AssetName::FontLicense,
        ],
        web: false,
    },
    PackageDefinition {
        target: Target::PhotoClient,
        platform: Platform::Windows,
        rust_platforms: &[Platform::Linux, Platform::Windows],
        format: PackageFormat::Zip {
            readme: "crates/natsume-photo-client/backend/README.md",
        },
        crates: &["natsume-photo-client", "natsume-photo-protocol"],
        binaries: &["natsume-photo-client"],
        assets: &[],
        web: false,
    },
    PackageDefinition {
        target: Target::PrintClient,
        platform: Platform::Windows,
        rust_platforms: &[Platform::Linux, Platform::Windows],
        format: PackageFormat::Zip {
            readme: "packaging/print-client/README.md",
        },
        crates: &["natsume-print-client", "natsume-print-protocol"],
        binaries: &["natsume-print-client"],
        assets: &[],
        web: false,
    },
];

/// Packages delivered on this host.
#[must_use]
pub fn packages_for(platform: Platform) -> Vec<Target> {
    PACKAGE_TARGETS
        .iter()
        .filter(|package| package.platform == platform)
        .map(|package| package.target)
        .collect()
}

/// Rust crates checked here but delivered on another host.
#[must_use]
pub fn shared_rust_crates(platform: Platform) -> Vec<&'static str> {
    let mut shared = Vec::new();
    for package in PACKAGE_TARGETS {
        if package.platform == platform || !package.rust_platforms.contains(&platform) {
            continue;
        }
        for &name in package.crates {
            if !shared.contains(&name) {
                shared.push(name);
            }
        }
    }
    shared
}

/// A target list could not be resolved for the requested host.
#[derive(Debug, Snafu)]
pub enum SelectionError {
    #[snafu(display("Expected all or one or more of: {}", Target::ALL.map(Target::as_str).join(", ")))]
    InvalidSelection,
    #[snafu(display("{target} requires {required}; host is {host}"))]
    WrongPlatform {
        target: Target,
        required: Platform,
        host: Platform,
    },
}

/// Parses target arguments, preserving the first occurrence of each target.
///
/// # Errors
/// Rejects unknown targets, mixed `all` selections and packages for another host.
pub fn selection(args: &[&str], platform: Platform) -> Result<Vec<Target>, SelectionError> {
    if matches!(args, [] | ["all"]) {
        let mut targets = match platform {
            Platform::Linux => vec![Target::Rust, Target::Web],
            Platform::Windows => Vec::new(),
        };
        targets.extend(packages_for(platform));
        return Ok(targets);
    }

    let mut selected = Vec::new();
    for &arg in args {
        let target = Target::ALL
            .into_iter()
            .find(|target| target.as_str() == arg)
            .context(InvalidSelectionSnafu)?;
        if !selected.contains(&target) {
            selected.push(target);
        }
    }
    for &target in &selected {
        if let Some(package) = target.package() {
            ensure!(
                package.platform == platform,
                WrongPlatformSnafu {
                    target,
                    required: package.platform,
                    host: platform
                }
            );
        }
    }
    Ok(selected)
}

/// Cargo arguments for workspace checks, including all entry points on Windows.
#[must_use]
pub fn rust_arguments(platform: Platform) -> Vec<&'static str> {
    rust_arguments_for(platform, PACKAGE_TARGETS)
}

fn rust_arguments_for(platform: Platform, packages: &[PackageDefinition]) -> Vec<&'static str> {
    let mut args = vec!["--workspace"];
    if platform == Platform::Windows {
        return args;
    }
    for package in packages {
        if !package.rust_platforms.contains(&platform) {
            args.extend(package.crates.iter().flat_map(|&name| ["--exclude", name]));
        }
    }
    args
}

/// Selects supported crate owners of repository-relative paths in sorted order.
/// A change outside a crate requires the whole workspace.
#[must_use]
pub fn changed_rust_arguments<'a>(files: &[&'a str], platform: Platform) -> Vec<&'a str> {
    let mut crates = BTreeSet::new();
    for file in files {
        if file.starts_with("xtask/") || file.starts_with("xtask\\") {
            crates.insert("xtask");
            continue;
        }
        let mut parts = file.splitn(3, ['/', '\\']);
        let (Some("crates"), Some(name), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            return rust_arguments(platform);
        };
        if name.is_empty() || path.is_empty() {
            return rust_arguments(platform);
        }
        if PACKAGE_TARGETS.iter().any(|package| {
            package.rust_platforms.contains(&platform) && package.crates.contains(&name)
        }) {
            crates.insert(name);
        }
    }
    crates.into_iter().flat_map(|name| ["-p", name]).collect()
}

#[cfg(test)]
mod tests {
    use super::{PACKAGE_TARGETS, PackageDefinition, Platform, rust_arguments, rust_arguments_for};

    #[test]
    fn windows_only_crates_are_excluded_only_from_linux_workspace_checks() {
        let mut packages = PACKAGE_TARGETS.to_vec();
        packages.push(PackageDefinition {
            platform: Platform::Windows,
            rust_platforms: &[Platform::Windows],
            crates: &["future-windows-client"],
            ..packages[0]
        });
        let mut linux = rust_arguments(Platform::Linux);
        linux.extend(["--exclude", "future-windows-client"]);
        assert_eq!(rust_arguments_for(Platform::Linux, &packages), linux);
        assert_eq!(
            rust_arguments_for(Platform::Windows, &packages),
            ["--workspace"]
        );
    }
}
