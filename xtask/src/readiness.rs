//! Preparation fingerprints for individual workspace targets.

use std::{
    collections::BTreeMap,
    env::consts::{ARCH, OS},
    fs::{self, File},
    io::{self, Read as _},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use snafu::{OptionExt as _, ResultExt as _, Snafu, ensure};

use crate::{
    Workspace, display_value,
    targets::{AssetName, Target},
};

/// A pinned download from the package manifest.
#[derive(Debug, Deserialize, Serialize)]
pub struct Asset {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub url: String,
    pub filename: String,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_sha256: Option<String>,
}

/// Asset metadata indexed by the names used in package definitions.
pub type Manifest = BTreeMap<AssetName, Asset>;

/// A preparation input or its recorded fingerprint could not be used.
#[derive(Debug, Snafu)]
pub enum ReadinessError {
    #[snafu(visibility(pub(crate)), display("Could not read {}", display_value(path.as_os_str())))]
    Read { path: PathBuf, source: io::Error },
    #[snafu(visibility(pub(crate)), display("Could not write {}", display_value(path.as_os_str())))]
    Write { path: PathBuf, source: io::Error },
    #[snafu(display("Could not parse {}", display_value(path.as_os_str())))]
    ParseManifest {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[snafu(display("Missing asset {name} in packaging/manifest.json"))]
    MissingAsset { name: AssetName },
    #[snafu(display("Could not serialize preparation inputs for {target}"))]
    Serialize {
        target: Target,
        source: serde_json::Error,
    },
    #[snafu(display("Preparation fingerprint changed for {target}"))]
    Changed { target: Target },
}

/// The underlying error identifies the stale marker or missing input.
#[derive(Debug, Snafu)]
#[snafu(display(
    "Run cargo xtask prepare {target} before this task (inputs are missing or changed)."
))]
pub struct NotPrepared {
    target: Target,
    source: ReadinessError,
}

pub(crate) fn manifest_asset(
    manifest: &Manifest,
    name: AssetName,
) -> Result<&Asset, ReadinessError> {
    manifest.get(&name).context(MissingAssetSnafu { name })
}

/// Computes the lowercase SHA-256 digest without buffering the entire file.
///
/// # Errors
/// Reports the path if opening or reading the file fails.
pub fn sha256(path: &Path) -> Result<String, ReadinessError> {
    let mut file = File::open(path).context(ReadSnafu { path })?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let count = file.read(&mut buffer).context(ReadSnafu { path })?;
        if count == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        hash.update(&buffer[..count]);
    }
}

impl Workspace {
    /// Reads the repository's download manifest at task execution time.
    ///
    /// # Errors
    /// Reports missing, unreadable or malformed manifest data.
    pub fn manifest(&self) -> Result<Manifest, ReadinessError> {
        let path = self.root.join("packaging/manifest.json");
        let bytes = fs::read(&path).context(ReadSnafu { path: &path })?;
        serde_json::from_slice(&bytes).context(ParseManifestSnafu { path })
    }

    fn input_paths(&self, target: Target) -> Result<Vec<String>, ReadinessError> {
        let inputs: &[&str] = match target {
            Target::Rust => &[
                "Cargo.toml",
                "Cargo.lock",
                "rust-toolchain.toml",
                "xtask/Cargo.toml",
            ],
            Target::Web => &[
                "web/package.json",
                "web/pnpm-lock.yaml",
                "web/pnpm-workspace.yaml",
                "web/.node-version",
            ],
            Target::PrintDomjudge => &["packaging/print-domjudge/template.typ"],
            _ => &[],
        };
        let mut paths: Vec<_> = inputs.iter().map(|&path| path.to_owned()).collect();
        if target == Target::Rust {
            let crates = self.root.join("crates");
            for entry in fs::read_dir(&crates).context(ReadSnafu { path: &crates })? {
                let entry = entry.context(ReadSnafu { path: &crates })?;
                let manifest = entry.path().join("Cargo.toml");
                if entry
                    .file_type()
                    .context(ReadSnafu { path: entry.path() })?
                    .is_dir()
                    && manifest
                        .try_exists()
                        .context(ReadSnafu { path: &manifest })?
                {
                    paths.push(format!(
                        "crates/{}/Cargo.toml",
                        entry.file_name().to_string_lossy()
                    ));
                }
            }
        }
        paths.sort_unstable();
        Ok(paths)
    }

    /// Hashes only the package definition, assets and files consumed by this target.
    ///
    /// # Errors
    /// Reports missing or unreadable inputs and serialization failures.
    pub fn fingerprint(&self, target: Target) -> Result<String, ReadinessError> {
        let mut hash = Sha256::new();
        hash.update(format!("{OS}\0{ARCH}\0"));
        let assets: &[AssetName] = if let Some(package) = target.package() {
            hash.update(serde_json::to_vec(package).context(SerializeSnafu { target })?);
            package.assets
        } else if target == Target::Rust && cfg!(target_os = "linux") {
            &[AssetName::Skia]
        } else {
            &[]
        };
        if !assets.is_empty() {
            let manifest = self.manifest()?;
            for &name in assets {
                let asset = manifest_asset(&manifest, name)?;
                hash.update(format!("{name}\0"));
                hash.update(serde_json::to_vec(asset).context(SerializeSnafu { target })?);
                hash.update([0]);
            }
        }
        for path in self.input_paths(target)? {
            let digest = sha256(&self.root.join(&path))?;
            hash.update(format!("{path}\0{digest}\0"));
        }
        Ok(hex::encode(hash.finalize()))
    }

    /// Location of the marker written by cargo xtask.
    #[must_use]
    pub fn ready_path(&self, target: Target) -> PathBuf {
        self.work().join(format!("xtask-prepared-{target}"))
    }

    /// Records the current fingerprints of successfully prepared targets.
    ///
    /// # Errors
    /// Reports input errors and failures creating the directory or writing a marker.
    pub fn record_prepared(&self, selected: &[Target]) -> Result<(), ReadinessError> {
        let work = self.work();
        fs::create_dir_all(&work).context(WriteSnafu { path: work })?;
        for &target in selected {
            let path = self.ready_path(target);
            fs::write(&path, self.fingerprint(target)?).context(WriteSnafu { path })?;
        }
        Ok(())
    }

    /// Checks each target against its recorded fingerprint.
    ///
    /// # Errors
    /// Identifies the first target whose marker or inputs are missing or changed.
    pub fn require_prepared(&self, selected: &[Target]) -> Result<(), NotPrepared> {
        for &target in selected {
            self.check_marker(target)
                .context(NotPreparedSnafu { target })?;
        }
        Ok(())
    }

    fn check_marker(&self, target: Target) -> Result<(), ReadinessError> {
        let path = self.ready_path(target);
        let recorded = fs::read(&path).context(ReadSnafu { path })?;
        ensure!(
            recorded == self.fingerprint(target)?.as_bytes(),
            ChangedSnafu { target }
        );
        Ok(())
    }
}
