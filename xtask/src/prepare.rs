//! Resolve the requested targets and prepare their inputs for offline use.

use std::{env, ffi::OsStr, fs, io, path::PathBuf, process::Command};

use snafu::{IntoError as _, ResultExt as _, Snafu, ensure};

use crate::{
    Workspace,
    assets::{self, AssetError},
    display_value,
    process::{RunError, Stdout, run},
    readiness::{ReadinessError, WriteSnafu},
    targets::{self, AssetName, PackageFormat, Platform, SelectionError, Target},
};

/// A requested target, dependency, asset or preparation marker could not be prepared.
#[derive(Debug, Snafu)]
pub enum PrepareError {
    #[snafu(transparent)]
    Selection { source: SelectionError },
    #[snafu(display("Preparation is not supported on {host}"))]
    UnsupportedHost { host: &'static str },
    #[snafu(display("Package preparation requires native amd64"))]
    PackageArchitecture,
    #[snafu(display("RUST_RELEASE_DIR must not be empty"))]
    EmptyReleaseDirectory,
    #[snafu(display("Could not remove {}", display_value(path.as_os_str())))]
    RemoveMarker { path: PathBuf, source: io::Error },
    #[snafu(display(
        "Rust dependency preparation failed. Cargo resolves dependencies for the workspace, including packages other than the build target. Check the Cargo output above, registry/mirror configuration, offline settings and network access. Keep Cargo.lock and the locked dependency versions unchanged."
    ))]
    Fetch { source: RunError },
    #[snafu(display("Web dependency preparation failed"))]
    Install { source: RunError },
    #[snafu(transparent)]
    Asset { source: AssetError },
    #[snafu(transparent)]
    Readiness { source: ReadinessError },
}

#[derive(Debug)]
struct Plan {
    targets: Vec<Target>,
    needs_skia: bool,
    needs_nfpm: bool,
}

fn plan(
    args: &[&str],
    platform: Platform,
    host_arch: &str,
    arch: Option<&OsStr>,
    release_dir: Option<&OsStr>,
) -> Result<Plan, PrepareError> {
    let mut targets = targets::selection(args, platform)?;
    // Decide before adding Rust for shared checks and packages that only need cargo fetch.
    let needs_skia = (targets.contains(&Target::Rust) && platform != Platform::Windows)
        || (targets.contains(&Target::Client) && release_dir.is_none());
    let packages = targets
        .iter()
        .filter_map(|target| target.package())
        .collect::<Vec<_>>();
    if !packages.is_empty() {
        ensure!(
            host_arch == "x86_64" && arch.is_none_or(|value| value == "amd64"),
            PackageArchitectureSnafu
        );
        ensure!(
            !release_dir.is_some_and(OsStr::is_empty),
            EmptyReleaseDirectorySnafu
        );
    }
    if (targets.contains(&Target::Shared) || (!packages.is_empty() && release_dir.is_none()))
        && !targets.contains(&Target::Rust)
    {
        targets.push(Target::Rust);
    }
    if packages.iter().any(|package| package.web) && !targets.contains(&Target::Web) {
        targets.push(Target::Web);
    }
    Ok(Plan {
        targets,
        needs_skia,
        needs_nfpm: packages
            .iter()
            .any(|package| package.format == PackageFormat::Deb),
    })
}

fn remove_markers(workspace: &Workspace, targets: &[Target]) -> Result<(), PrepareError> {
    for &target in targets {
        let path = workspace.ready_path(target);
        if let Err(source) = fs::remove_file(&path)
            && source.kind() != io::ErrorKind::NotFound
        {
            return Err(RemoveMarkerSnafu { path }.into_error(source));
        }
    }
    Ok(())
}

/// Fetches locked dependencies and installs the assets for the selected targets.
///
/// # Errors
/// Reports invalid selections, unsupported hosts, command failures and invalid inputs.
pub fn prepare(workspace: &Workspace, args: &[&str]) -> Result<(), PrepareError> {
    let platform = match env::consts::OS {
        "linux" => Platform::Linux,
        "windows" => Platform::Windows,
        host => return UnsupportedHostSnafu { host }.fail(),
    };
    let plan = plan(
        args,
        platform,
        env::consts::ARCH,
        env::var_os("ARCH").as_deref(),
        env::var_os("RUST_RELEASE_DIR").as_deref(),
    )?;
    let work = workspace.work();
    fs::create_dir_all(&work).context(WriteSnafu { path: work })?;
    remove_markers(workspace, &plan.targets)?;

    if plan.targets.contains(&Target::Rust) {
        tracing::info!("[prepare] Fetching locked Rust workspace dependencies...");
        run(
            Command::new("cargo")
                .args(["fetch", "--locked"])
                .current_dir(&workspace.root),
            Stdout::Stream,
        )
        .context(FetchSnafu)?;
    }
    if plan.needs_skia {
        assets::prepare_skia(workspace)?;
    }
    if plan.targets.contains(&Target::Web) {
        tracing::info!("[prepare] Installing locked Web dependencies...");
        run(
            Command::new("pnpm")
                .args(["install", "--frozen-lockfile"])
                .current_dir(workspace.root.join("web")),
            Stdout::Stream,
        )
        .context(InstallSnafu)?;
    }
    if plan.needs_nfpm {
        assets::tool(workspace, AssetName::Nfpm)?;
    }
    if plan.targets.contains(&Target::Client) {
        assets::tool(workspace, AssetName::Caddy)?;
        assets::client_licenses(workspace)?;
        assets::avatar(workspace)?;
    }
    if plan.targets.contains(&Target::PrintDomjudge) {
        assets::print_assets(workspace)?;
    }

    if let Err(error) = workspace.record_prepared(&plan.targets) {
        // A later fingerprint or write can fail after earlier markers were written.
        if let Err(cleanup) = remove_markers(workspace, &plan.targets) {
            tracing::error!("{cleanup}");
        }
        return Err(error.into());
    }
    let names = plan
        .targets
        .iter()
        .map(|target| target.as_str())
        .collect::<Vec<_>>();
    tracing::info!("Prepared: {}", names.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::{PrepareError, plan};
    use crate::targets::{Platform, Target};

    #[test]
    fn only_explicit_rust_and_client_source_builds_need_skia() -> Result<(), PrepareError> {
        use Target::{Client, PrintDomjudge, Rust, Server, Shared, Web};

        let linux = |args: &[&str], release| plan(args, Platform::Linux, "x86_64", None, release);
        let release = Some(OsStr::new("out"));
        let shared = linux(&["shared"], None)?;
        assert_eq!(shared.targets, [Shared, Rust]);
        assert!(!shared.needs_skia && !shared.needs_nfpm);
        assert!(linux(&["shared", "rust"], release)?.needs_skia);

        let client = linux(&["client"], None)?;
        assert_eq!(client.targets, [Client, Rust]);
        assert!(client.needs_skia && client.needs_nfpm);
        let prebuilt = linux(&["client"], release)?;
        assert_eq!(prebuilt.targets, [Client]);
        assert!(!prebuilt.needs_skia && prebuilt.needs_nfpm);
        assert!(linux(&["rust", "client"], release)?.needs_skia);

        let server = linux(&["server"], None)?;
        assert_eq!(server.targets, [Server, Rust, Web]);
        assert!(!server.needs_skia && server.needs_nfpm);
        assert_eq!(linux(&["server", "web"], release)?.targets, [Server, Web]);
        let print = linux(&["print-domjudge"], None)?;
        assert_eq!(print.targets, [PrintDomjudge, Rust]);
        assert!(!print.needs_skia && print.needs_nfpm);
        Ok(())
    }

    #[test]
    fn windows_source_builds_fetch_rust_without_linux_assets() -> Result<(), PrepareError> {
        use Target::{PhotoClient, PrintClient, Rust};

        let windows =
            |args: &[&str], release| plan(args, Platform::Windows, "x86_64", None, release);
        let all = windows(&[], None)?;
        assert_eq!(all.targets, [PhotoClient, PrintClient, Rust]);
        assert!(!all.needs_skia && !all.needs_nfpm);
        assert!(!windows(&["rust"], None)?.needs_skia);
        let prebuilt = windows(&["print-client"], Some(OsStr::new("out")))?;
        assert_eq!(prebuilt.targets, [PrintClient]);
        Ok(())
    }

    #[test]
    fn package_architecture_and_release_directory_are_validated() -> Result<(), PrepareError> {
        let linux = Platform::Linux;
        for (host, arch) in [
            ("aarch64", None),
            ("x86_64", Some("arm64")),
            ("x86_64", Some("")),
        ] {
            assert!(matches!(
                plan(&["server"], linux, host, arch.map(OsStr::new), None),
                Err(PrepareError::PackageArchitecture)
            ));
        }
        assert!(matches!(
            plan(&["client"], linux, "x86_64", None, Some(OsStr::new(""))),
            Err(PrepareError::EmptyReleaseDirectory)
        ));
        plan(
            &["client"],
            linux,
            "x86_64",
            Some(OsStr::new("amd64")),
            None,
        )?;
        plan(
            &["shared"],
            linux,
            "aarch64",
            Some(OsStr::new("arm64")),
            None,
        )?;
        Ok(())
    }
}
