//! Download and install checksum-pinned build tools and package inputs.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use snafu::{ResultExt as _, Snafu, ensure};
use tempfile::{NamedTempFile, tempdir_in};
use url::Url;

use crate::{
    Workspace, display_value,
    process::{RunError, Stdout, run},
    readiness::{Asset, Manifest, ReadSnafu, ReadinessError, WriteSnafu, manifest_asset, sha256},
    targets::AssetName,
};

/// A download, archive member or installed asset could not be used.
#[derive(Debug, Snafu)]
pub enum AssetError {
    #[snafu(transparent)]
    Readiness { source: ReadinessError },
    #[snafu(transparent)]
    Command { source: RunError },
    #[snafu(display("Checksum mismatch: {}", display_value(OsStr::new(filename))))]
    Checksum { filename: String },
    #[snafu(display(
        "Checksum mismatch: {}; remove the corrupt cache explicitly.",
        display_value(OsStr::new(filename))
    ))]
    CorruptCache { filename: String },
    #[snafu(display("Expected a regular archive member: {member}"))]
    InvalidMember { member: String },
    #[snafu(display("{name} executable checksum mismatch"))]
    BinaryChecksum { name: &'static str },
    #[snafu(display("Client builds require the prepared Linux amd64 Skia library"))]
    SkiaPlatform,
    #[snafu(display("Update packaging/manifest.json for the locked Skia version"))]
    SkiaVersion,
    #[snafu(display("Run cargo xtask prepare rust to prepare the pinned Skia library"))]
    SkiaNotPrepared,
    #[snafu(display("Could not parse the Gravatar profile"))]
    Profile { source: serde_json::Error },
    #[snafu(display("Could not parse the Gravatar avatar URL"))]
    ParseAvatarUrl { source: url::ParseError },
    #[snafu(display("Expected a Gravatar HTTPS avatar URL"))]
    InvalidAvatarUrl,
    #[snafu(display("Expected a complete 512 x 512 PNG avatar"))]
    InvalidAvatar,
    #[snafu(display(
        "Could not copy {} to {}",
        display_value(from.as_os_str()), display_value(to.as_os_str())
    ))]
    Copy {
        from: PathBuf,
        to: PathBuf,
        source: io::Error,
    },
}

fn curl(workspace: &Workspace, url: &str, path: &Path, options: &[&str]) -> Result<(), AssetError> {
    run(
        Command::new("curl")
            .current_dir(&workspace.root)
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
            ])
            .args(options)
            .arg(url)
            .arg("--output")
            .arg(path),
        Stdout::Stream,
    )?;
    Ok(())
}

fn download(workspace: &Workspace, asset: &Asset) -> Result<PathBuf, AssetError> {
    let directory = workspace.work().join("downloads");
    fs::create_dir_all(&directory).context(WriteSnafu { path: &directory })?;
    let destination = directory.join(&asset.filename);
    if !destination
        .try_exists()
        .context(ReadSnafu { path: &destination })?
    {
        let temporary = NamedTempFile::new_in(&directory)
            .context(WriteSnafu { path: &directory })?
            .into_temp_path();
        curl(
            workspace,
            &asset.url,
            &temporary,
            &[
                "--retry",
                "3",
                "--retry-all-errors",
                "--connect-timeout",
                "10",
                "--max-time",
                "90",
            ],
        )?;
        ensure!(
            sha256(&temporary)? == asset.sha256,
            ChecksumSnafu {
                filename: &asset.filename
            }
        );
        temporary
            .persist(&destination)
            .map_err(|error| error.error)
            .context(WriteSnafu { path: &destination })?;
    }
    ensure!(
        sha256(&destination)? == asset.sha256,
        CorruptCacheSnafu {
            filename: &asset.filename
        }
    );
    Ok(destination)
}

#[cfg(unix)]
pub(crate) fn set_mode(path: &Path, mode: u32) -> Result<(), ReadinessError> {
    use std::os::unix::fs::PermissionsExt as _;

    fs::set_permissions(path, fs::Permissions::from_mode(mode)).context(WriteSnafu { path })
}

pub(crate) fn copy(from: &Path, to: &Path) -> Result<(), AssetError> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).context(WriteSnafu { path: parent })?;
    }
    fs::copy(from, to).context(CopySnafu { from, to })?;
    Ok(())
}

fn extract(
    workspace: &Workspace,
    archive: &Path,
    member: &str,
    destination: &Path,
    mode: u32,
) -> Result<(), AssetError> {
    let work = workspace.work();
    let temporary = tempdir_in(&work).context(WriteSnafu { path: work })?;
    run(
        Command::new("tar")
            .current_dir(&workspace.root)
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(temporary.path())
            .args(["--no-same-owner", member]),
        Stdout::Stream,
    )?;
    let source = temporary.path().join(member);
    ensure!(
        fs::symlink_metadata(&source)
            .context(ReadSnafu { path: &source })?
            .is_file(),
        InvalidMemberSnafu { member }
    );
    copy(&source, destination)?;
    #[cfg(unix)]
    set_mode(destination, mode)?;
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

fn verify_binary(asset: &Asset, path: &Path, name: &'static str) -> Result<(), AssetError> {
    ensure!(
        asset.binary_sha256.as_deref() == Some(sha256(path)?.as_str()),
        BinaryChecksumSnafu { name }
    );
    Ok(())
}

pub(crate) fn tool(workspace: &Workspace, name: AssetName) -> Result<(), AssetError> {
    let manifest = workspace.manifest()?;
    let asset = manifest_asset(&manifest, name)?;
    let archive = download(workspace, asset)?;
    let member = name.to_string();
    let destination = workspace.work().join("tools").join(&member);
    extract(workspace, &archive, &member, &destination, 0o755)?;
    if name == AssetName::Caddy {
        verify_binary(asset, &destination, "Caddy")?;
    }
    Ok(())
}

fn skia_asset<'a>(workspace: &Workspace, manifest: &'a Manifest) -> Result<&'a Asset, AssetError> {
    ensure!(
        cfg!(all(target_os = "linux", target_arch = "x86_64")),
        SkiaPlatformSnafu
    );
    let skia = manifest_asset(manifest, AssetName::Skia)?;
    let path = workspace.root.join("Cargo.lock");
    let lock = fs::read_to_string(&path).context(ReadSnafu { path })?;
    ensure!(
        skia.version.as_ref().is_some_and(|version| {
            lock.contains(&format!(
                "name = \"skia-bindings\"\nversion = \"{version}\""
            ))
        }),
        SkiaVersionSnafu
    );
    Ok(skia)
}

pub(crate) fn prepare_skia(workspace: &Workspace) -> Result<(), AssetError> {
    let manifest = workspace.manifest()?;
    download(workspace, skia_asset(workspace, &manifest)?)?;
    Ok(())
}

/// Returns the local archive URL template used by the Skia build script.
///
/// # Errors
/// Rejects an unsupported host, a mismatched lockfile or a missing or corrupt archive.
pub fn skia_environment(workspace: &Workspace) -> Result<Vec<(String, String)>, AssetError> {
    let manifest = workspace.manifest()?;
    let skia = skia_asset(workspace, &manifest)?;
    let downloads = workspace.work().join("downloads");
    let archive = downloads.join(&skia.filename);
    ensure!(
        archive.try_exists().context(ReadSnafu { path: &archive })?
            && sha256(&archive)? == skia.sha256,
        SkiaNotPreparedSnafu
    );
    Ok(vec![(
        "SKIA_BINARIES_URL".to_owned(),
        format!(
            "file://{}/skia-binaries-{{key}}.tar.gz",
            downloads.display()
        ),
    )])
}

/// Installs the Caddy and Skia notices included in the client package.
///
/// # Errors
/// Reports unavailable, corrupt or malformed archives and installation failures.
pub fn client_licenses(workspace: &Workspace) -> Result<(), AssetError> {
    let manifest = workspace.manifest()?;
    let directory = workspace.work().join("licenses/client");
    for (name, member, filename) in [
        (AssetName::Caddy, "LICENSE", "Caddy-LICENSE"),
        (
            AssetName::Skia,
            "skia-binaries/LICENSE_SKIA",
            "Skia-LICENSE",
        ),
    ] {
        let archive = download(workspace, manifest_asset(&manifest, name)?)?;
        extract(
            workspace,
            &archive,
            member,
            &directory.join(filename),
            0o644,
        )?;
    }
    Ok(())
}

/// Installs Typst, its notices, the font and the print template for the wrapper.
///
/// # Errors
/// Reports missing or invalid inputs and extraction or installation failures.
pub fn print_assets(workspace: &Workspace) -> Result<(), AssetError> {
    let manifest = workspace.manifest()?;
    let runtime = workspace.runtime();
    let typst = manifest_asset(&manifest, AssetName::Typst)?;
    let archive = download(workspace, typst)?;
    for (member, filename, mode) in [
        ("typst", "typst", 0o755),
        ("LICENSE", "licenses/Typst-LICENSE", 0o644),
        ("NOTICE", "licenses/Typst-NOTICE", 0o644),
    ] {
        let member = format!("typst-x86_64-unknown-linux-musl/{member}");
        extract(workspace, &archive, &member, &runtime.join(filename), mode)?;
    }
    verify_binary(typst, &runtime.join("typst"), "Typst")?;
    for (name, filename) in [
        (AssetName::Font, "fonts/NotoSansMonoCJKsc-Regular.otf"),
        (AssetName::FontLicense, "licenses/Noto-OFL.txt"),
    ] {
        let source = download(workspace, manifest_asset(&manifest, name)?)?;
        copy(&source, &runtime.join(filename))?;
    }
    copy(
        &workspace.root.join("packaging/print-domjudge/template.typ"),
        &runtime.join("template.typ"),
    )
}

fn avatar_url(value: &str) -> Result<Url, AssetError> {
    let mut url = Url::parse(value).context(ParseAvatarUrlSnafu)?;
    let gravatar = url
        .host_str()
        .is_some_and(|host| host == "gravatar.com" || host.ends_with(".gravatar.com"));
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && gravatar
            && url.path().starts_with("/avatar/"),
        InvalidAvatarUrlSnafu
    );
    url.set_query(Some("s=512&d=404"));
    url.set_fragment(None);
    Ok(url)
}

pub(crate) fn avatar(workspace: &Workspace) -> Result<(), AssetError> {
    #[derive(Deserialize)]
    struct Profile {
        avatar_url: String,
    }

    const OPTIONS: &[&str] = &[
        "--connect-timeout",
        "10",
        "--max-time",
        "30",
        "--retry",
        "2",
        "--max-filesize",
        "2097152",
    ];
    const PREFIX: &[u8; 24] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x02\0\0\0\x02\0";
    const SUFFIX: &[u8; 12] = b"\0\0\0\0IEND\xaeB\x60\x82";

    let work = workspace.work();
    let temporary = tempdir_in(&work).context(WriteSnafu { path: &work })?;
    let profile = temporary.path().join("profile.json");
    curl(
        workspace,
        "https://api.gravatar.com/v3/profiles/4o3f",
        &profile,
        OPTIONS,
    )?;
    let data = fs::read(&profile).context(ReadSnafu { path: profile })?;
    let profile: Profile = serde_json::from_slice(&data).context(ProfileSnafu)?;
    let url = avatar_url(&profile.avatar_url)?;
    let image = temporary.path().join("avatar.png");
    curl(workspace, url.as_str(), &image, OPTIONS)?;
    let bytes = fs::read(&image).context(ReadSnafu { path: &image })?;
    ensure!(
        bytes.starts_with(PREFIX) && bytes.ends_with(SUFFIX),
        InvalidAvatarSnafu
    );
    #[cfg(unix)]
    set_mode(&image, 0o644)?;
    let destination = work.join("author-avatar.png");
    fs::rename(&image, &destination).context(WriteSnafu { path: &destination })?;
    tracing::info!(
        "Author avatar: {} (SHA-256 {})",
        display_value(destination.as_os_str()),
        sha256(&destination)?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{AssetError, avatar_url};

    #[test]
    fn avatar_url_replaces_the_query_and_removes_the_fragment() -> Result<(), AssetError> {
        for host in ["gravatar.com", "0.gravatar.com", "a.b.gravatar.com"] {
            let url = avatar_url(&format!("https://{host}/avatar/id?d=old&s=16#fragment"))?;
            assert_eq!(
                url.as_str(),
                format!("https://{host}/avatar/id?s=512&d=404")
            );
        }
        Ok(())
    }

    #[test]
    fn avatar_url_rejects_untrusted_origins_credentials_and_paths() {
        for input in [
            "invalid",
            "http://gravatar.com/avatar/id",
            "https://name@gravatar.com/avatar/id",
            "https://:password@gravatar.com/avatar/id",
            "https://fakegravatar.com/avatar/id",
            "https://gravatar.com.example.org/avatar/id",
            "https://gravatar.com@other.example/avatar/id",
            "https://gravatar.com/avatar",
            "https://gravatar.com/avatar/../other",
            "https://gravatar.com/profile/avatar/id",
        ] {
            assert!(avatar_url(input).is_err(), "{input}");
        }
    }
}
