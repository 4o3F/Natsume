//! Offline checks, tests, release builds and generated file comparisons.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use snafu::{OptionExt as _, ResultExt as _, Snafu, ensure};
use tempfile::{Builder, TempDir};

use crate::{
    Workspace,
    assets::{AssetError, skia_environment},
    process::{OFFLINE, RunError, Stdout, run},
    readiness::{NotPrepared, ReadinessError, WriteSnafu},
    targets::{self, Platform, SelectionError, Target},
};

/// Operations that accept the same list of workspace targets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Check,
    Test,
    Build,
}

/// A target, prepared input, external command or generated file could not be used.
#[derive(Debug, Snafu)]
pub enum BuildError {
    #[snafu(transparent)]
    Selection { source: SelectionError },
    #[snafu(display("Build tasks are not supported on {}", env::consts::OS))]
    UnsupportedHost,
    #[snafu(display("shared requires supported cross-platform crates and is only for check/test"))]
    InvalidShared,
    #[snafu(display("build needs a Rust or Web target"))]
    MissingTarget,
    #[snafu(transparent)]
    NotPrepared { source: NotPrepared },
    #[snafu(transparent)]
    Asset { source: AssetError },
    #[snafu(transparent)]
    Readiness { source: ReadinessError },
    #[snafu(transparent)]
    Command { source: RunError },
    #[snafu(display(
        "Helper tests require cargo-nextest. Install it with: cargo install cargo-nextest --version 0.9.150 --locked"
    ))]
    Nextest { source: RunError },
}

#[derive(Debug, Default)]
struct Plan<'a> {
    packages: Vec<&'a str>,
    binaries: Vec<&'static str>,
    web: bool,
    needs_skia: bool,
}

fn plan(action: Action, args: &[&str], platform: Platform) -> Result<Plan<'static>, BuildError> {
    let selected = targets::selection(args, platform)?;
    let mut shared = Vec::new();
    if selected.contains(&Target::Shared) {
        shared = targets::shared_rust_crates(platform);
        ensure!(
            !shared.is_empty() && action != Action::Build,
            InvalidSharedSnafu
        );
    }

    let packages = selected
        .iter()
        .filter_map(|target| target.package())
        .collect::<Vec<_>>();
    let all_rust = selected.contains(&Target::Rust);
    let mut plan = Plan {
        web: selected.contains(&Target::Web)
            || (action == Action::Build && packages.iter().any(|package| package.web)),
        needs_skia: platform == Platform::Linux && (all_rust || selected.contains(&Target::Client)),
        ..Plan::default()
    };
    if all_rust {
        plan.packages = targets::rust_arguments(platform);
    } else {
        let crates = packages.iter().flat_map(|package| package.crates).copied();
        for name in crates.chain(shared) {
            if !plan.packages.contains(&name) {
                plan.packages.extend(["-p", name]);
            }
        }
        if action == Action::Build {
            for package in packages {
                plan.binaries.extend_from_slice(package.binaries);
            }
        }
    }
    ensure!(
        action != Action::Build || !plan.packages.is_empty() || plan.web,
        MissingTargetSnafu
    );
    Ok(plan)
}

/// Runs the requested operation for the selected targets, using the host defaults when omitted.
///
/// # Errors
/// Reports invalid targets, missing preparation, invalid assets or failed commands.
pub fn run_targets(workspace: &Workspace, action: Action, args: &[&str]) -> Result<(), BuildError> {
    let platform = Platform::host().context(UnsupportedHostSnafu)?;
    plan(action, args, platform)?.execute(workspace, action)
}

/// Checks the crates owning changed files, skipping preparation if no crate applies.
///
/// # Errors
/// Reports an unsupported host, missing preparation, invalid assets or failed Clippy.
pub fn check_changed(workspace: &Workspace, files: &[&str]) -> Result<(), BuildError> {
    let platform = Platform::host().context(UnsupportedHostSnafu)?;
    let packages = targets::changed_rust_arguments(files, platform);
    if packages.is_empty() {
        return Ok(());
    }
    let needs_skia = platform == Platform::Linux
        && (packages.contains(&"--workspace")
            || Target::Client
                .package()
                .is_some_and(|client| client.crates.iter().any(|name| packages.contains(name))));
    Plan {
        packages,
        needs_skia,
        ..Plan::default()
    }
    .execute(workspace, Action::Check)
}

fn offline(tool: &str, cwd: &Path) -> Command {
    let mut command = Command::new(tool);
    command.current_dir(cwd).envs(OFFLINE);
    command
}

impl Plan<'_> {
    fn execute(self, workspace: &Workspace, action: Action) -> Result<(), BuildError> {
        let rust = !self.packages.is_empty();
        if rust {
            workspace.require_prepared(&[Target::Rust])?;
        }
        if self.web {
            workspace.require_prepared(&[Target::Web])?;
        }
        if rust {
            let skia = if self.needs_skia {
                skia_environment(workspace)?
            } else {
                Vec::new()
            };
            let cargo = || {
                let mut command = offline("cargo", &workspace.root);
                command.envs(skia.iter().map(|(key, value)| (key, value)));
                command
            };
            match action {
                Action::Check => {
                    run(
                        cargo().arg("clippy").args(self.packages).args([
                            "--all-targets",
                            "--all-features",
                            "--frozen",
                            "--",
                            "-D",
                            "warnings",
                        ]),
                        Stdout::Stream,
                    )?;
                }
                Action::Test => test_rust(cargo, self.packages)?,
                Action::Build => {
                    run(
                        cargo()
                            .args(["build", "--release", "--frozen"])
                            .args(self.packages)
                            .args(self.binaries.into_iter().flat_map(|name| ["--bin", name])),
                        Stdout::Stream,
                    )?;
                }
            }
        }
        if self.web {
            let script = match action {
                Action::Check => "typecheck",
                Action::Test => "test",
                Action::Build => "build",
            };
            run(
                offline("pnpm", &workspace.root.join("web")).arg(script),
                Stdout::Stream,
            )?;
        }
        Ok(())
    }
}

fn test_rust(cargo: impl Fn() -> Command, mut packages: Vec<&str>) -> Result<(), BuildError> {
    const HELPER: &str = "natsume-workstation-helper";
    let all_rust = packages.contains(&"--workspace");
    let test_helper = cfg!(target_os = "linux") && (all_rust || packages.contains(&HELPER));
    if test_helper {
        run(cargo().args(["nextest", "--version"]), Stdout::Capture).context(NextestSnafu)?;
        if all_rust {
            packages.extend(["--exclude", HELPER]);
        } else if let Some(index) = packages.windows(2).position(|pair| pair == ["-p", HELPER]) {
            packages.drain(index..index + 2);
        }
    }
    if !packages.is_empty() {
        run(
            cargo()
                .arg("test")
                .args(packages)
                .args(["--all-features", "--frozen"]),
            Stdout::Stream,
        )?;
    }
    if test_helper {
        run(
            cargo().args(["nextest", "run", "-p", HELPER, "--all-features", "--frozen"]),
            Stdout::Stream,
        )?;
    }
    Ok(())
}

pub(crate) fn temporary_directory(
    workspace: &Workspace,
    prefix: &str,
) -> Result<TempDir, ReadinessError> {
    let work = workspace.work();
    fs::create_dir_all(&work).context(WriteSnafu { path: &work })?;
    Builder::new()
        .prefix(prefix)
        .tempdir_in(&work)
        .context(WriteSnafu { path: work })
}

fn diff(workspace: &Workspace, left: &Path, right: &Path) -> Result<(), RunError> {
    run(
        Command::new("diff")
            .current_dir(&workspace.root)
            .args(["-u", "--"])
            .arg(left)
            .arg(right),
        Stdout::Stream,
    )?;
    Ok(())
}

/// Exports the server's TypeScript definitions, or compares a formatted temporary copy.
///
/// # Errors
/// Reports missing inputs, temporary directory errors, failed commands or a difference.
pub fn export_api(workspace: &Workspace, check: bool) -> Result<(), BuildError> {
    const TYPES: &str = "web/src/api/generated/types.ts";
    workspace.require_prepared(&[Target::Rust, Target::Web])?;
    let directory = check
        .then(|| temporary_directory(workspace, "api-"))
        .transpose()?;
    let output = directory.as_ref().map_or_else(
        || PathBuf::from(TYPES),
        |directory| directory.path().join("types.ts"),
    );
    run(
        offline("cargo", &workspace.root)
            .args([
                "run",
                "--frozen",
                "-p",
                "natsume-server",
                "--bin",
                "export-typescript",
                "--",
            ])
            .arg(&output),
        Stdout::Stream,
    )?;
    run(
        offline("pnpm", &workspace.root.join("web"))
            .args(["exec", "prettier", "--write"])
            .arg(workspace.root.join(&output)),
        Stdout::Stream,
    )?;
    if check {
        diff(workspace, &workspace.root.join(TYPES), &output)?;
    }
    Ok(())
}

/// Recreates each server database from its migrations and checks its committed schema.
///
/// # Errors
/// Reports temporary file errors, failed commands or a schema difference.
pub fn check_schema(workspace: &Workspace) -> Result<(), BuildError> {
    // Diesel silently skips formatting when rustfmt is unavailable.
    run(
        Command::new("rustfmt")
            .current_dir(&workspace.root)
            .arg("--version"),
        Stdout::Stream,
    )?;
    let base = workspace.root.join("crates/natsume-server/diesel");
    for tree in ["business", "journal"] {
        let source = base.join(tree);
        let directory = temporary_directory(workspace, "schema-")?;
        let database = directory.path().join("schema.sqlite3");
        let diesel = || {
            let mut command = offline("diesel", &workspace.root);
            command
                .arg("--database-url")
                .arg(&database)
                .arg("--config-file");
            command
        };
        // Running migrations with the project's config would overwrite the committed schema.
        run(
            diesel()
                .args(["/dev/null", "migration", "run", "--migration-dir"])
                .arg(source.join("migrations")),
            Stdout::Stream,
        )?;
        let schema = run(
            diesel().arg(source.join("diesel.toml")).arg("print-schema"),
            Stdout::Capture,
        )?;
        let generated = directory.path().join("schema.rs");
        fs::write(&generated, schema).context(WriteSnafu { path: &generated })?;
        diff(workspace, &generated, &source.join("schema.rs"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Action, BuildError, plan};
    use crate::targets::Platform;

    #[test]
    fn windows_defaults_to_portable_packages_and_rejects_shared() -> Result<(), BuildError> {
        let windows = |action, args: &[&str]| plan(action, args, Platform::Windows);
        let build = windows(Action::Build, &[])?;
        assert_eq!(
            build.packages,
            [
                "-p",
                "natsume-photo-client",
                "-p",
                "natsume-photo-protocol",
                "-p",
                "natsume-print-client",
                "-p",
                "natsume-print-protocol",
            ]
        );
        assert_eq!(
            build.binaries,
            ["natsume-photo-client", "natsume-print-client"]
        );
        assert!(!build.web && !build.needs_skia);
        let check = windows(Action::Check, &["rust"])?;
        assert_eq!(check.packages, ["--workspace"]);
        assert!(!check.needs_skia);
        for action in [Action::Check, Action::Test] {
            assert!(matches!(
                windows(action, &["shared"]),
                Err(BuildError::InvalidShared)
            ));
        }
        Ok(())
    }
}
