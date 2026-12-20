//! Native package commands run against private manifests, assets and tools.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use std::{fs, path::Path, process::Command};

use serde_json::{Value, json};
use tempfile::TempDir;
use xtask::{
    Workspace,
    targets::{Platform, packages_for},
};

use common::{TestError, run, script};

const NFPM: &str = r#"
test "$PWD" = "$NATSUME_XTASK_ROOT"
test "$#" = 7
test "$1 $2 $3 $4 $6" = "package --packager deb --config --target"
test -d "$7"
case "$7" in */) ;; *) exit 90 ;; esac
name=$(awk '$1 == "name:" { print $2; exit }' "$5")
cp "$5" "rendered-$name.yaml"
printf '%s %s\n' "$name" "$7" >> packages.log
"#;

const SHLIBDEPS: &str = r#"
test -d debian/natsume-print-domjudge/DEBIAN
grep -qx 'Architecture: amd64' debian/control
test "$1" = -O
printf '%s\n' "$*" >> "$NATSUME_XTASK_ROOT/scanned.log"
shift
while [ "$#" -gt 0 ]; do
    test "$1" = -e
    test "$(stat -c %a "$2")" = 755
    test "$(cat "$2")" = "${2##*/}"
    shift 2
done
printf 'shlibs:Depends=libc6, libgcc-s1 (>= 4.2)\n'
"#;

fn fixture() -> Result<(TempDir, Workspace), TestError> {
    let (directory, workspace) = common::fixture()?;
    let root = &workspace.root;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace.package]\nversion = \"2.10.3\"\n",
    )?;
    let targets = packages_for(Platform::Linux);
    for target in &targets {
        let manifest = format!("packaging/{target}/nfpm.yaml");
        fs::create_dir_all(root.join(format!("packaging/{target}")))?;
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(&manifest),
            root.join(manifest),
        )?;
    }
    workspace.record_prepared(&targets)?;
    fs::create_dir_all(workspace.work().join("tools"))?;
    script(root, "nfpm", NFPM)?;
    fs::rename(root.join("bin/nfpm"), workspace.work().join("tools/nfpm"))?;
    script(root, "dpkg-shlibdeps", SHLIBDEPS)?;
    let release = root.join("target/release");
    fs::create_dir_all(&release)?;
    for name in [
        "natsume-server",
        "natsume-server-setup",
        "natsume-print-domjudge",
    ] {
        fs::write(release.join(name), name)?;
    }
    fs::create_dir_all(workspace.runtime())?;
    fs::write(workspace.runtime().join("typst"), "typst")?;
    Ok((directory, workspace))
}

fn package(workspace: &Workspace, args: &[&str]) -> Command {
    common::command(workspace, "package", args)
}

fn config(workspace: &Workspace, target: &str) -> Result<Value, TestError> {
    let path = workspace
        .root
        .join(format!("rendered-natsume-{target}.yaml"));
    Ok(serde_saphyr::from_str(&fs::read_to_string(path)?)?)
}

#[test]
fn all_manifests_preserve_explicit_debian_versions_and_scan_the_installed_binaries()
-> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let scanned = workspace.root.join("scanned.log");
    for version in ["2.10.3-1", "2.10.3~rc.1", "1:2.10.3-1"] {
        fs::write(&scanned, "")?;
        run(&mut package(&workspace, &["all", "--version", version]), 0)?;
        for name in ["server", "client", "print-domjudge"] {
            let config = config(&workspace, name)?;
            assert_eq!(config["version"], version, "{name}");
            assert_eq!(config["version_schema"], "none", "{name}");
            assert_eq!(config["arch"], "amd64", "{name}");
            assert_eq!(config["umask"], 0o022, "{name}");
            assert!(!config["contents"].to_string().contains("${"));
        }
        let server = config(&workspace, "server")?;
        assert_eq!(server["depends"], json!(["libc6", "libgcc-s1 (>= 4.2)"]));
        assert_eq!(
            server["contents"][1]["dst"],
            "/usr/bin/natsume-server-setup"
        );
        assert_eq!(server["contents"][1]["file_info"]["mode"], 0o755);
        assert_eq!(
            server["scripts"]["postinstall"],
            "packaging/server/scripts/postinstall.sh"
        );
        let print = config(&workspace, "print-domjudge")?;
        assert_eq!(
            print["depends"],
            json!(["ca-certificates", "libc6", "libgcc-s1 (>= 4.2)"])
        );
        assert_eq!(
            fs::read_to_string(&scanned)?,
            concat!(
                "-O -e debian/natsume-print-domjudge/usr/bin/natsume-server -e debian/natsume-print-domjudge/usr/bin/natsume-server-setup\n",
                "-O -e debian/natsume-print-domjudge/usr/bin/natsume-print-domjudge -e debian/natsume-print-domjudge/usr/bin/typst\n"
            )
        );
    }
    Ok(())
}

#[test]
fn default_packages_use_prepared_notices_fonts_and_runtime_paths() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let log = run(&mut package(&workspace, &["--ci"]), 0)?;
    let output = workspace.root.join("dist/packages");
    assert!(
        log.contains(&format!(
            "Packages: {} (version 2.10.3~ci1)",
            output.display()
        )),
        "{log}"
    );
    let calls = fs::read_to_string(workspace.root.join("packages.log"))?;
    let path = output.display();
    assert_eq!(
        calls,
        format!("natsume-server {path}/\nnatsume-client {path}/\nnatsume-print-domjudge {path}/\n")
    );
    let client = config(&workspace, "client")?;
    assert_eq!(client["version"], "2.10.3~ci1");
    assert_eq!(client["depends"][0], "ca-certificates");
    assert!(!client["depends"].to_string().contains("libc6"));
    for (index, asset) in [
        (3, "tools/caddy"),
        (4, "author-avatar.png"),
        (5, "licenses/client/Caddy-LICENSE"),
        (6, "licenses/client/Skia-LICENSE"),
    ] {
        let input = &client["contents"][index];
        assert_eq!(
            input["src"],
            workspace.work().join(asset).to_string_lossy().as_ref()
        );
        assert_eq!(
            input["file_info"]["mode"],
            if index == 3 { 0o755 } else { 0o644 }
        );
    }
    let print = config(&workspace, "print-domjudge")?;
    for (index, asset) in [
        (1, "typst"),
        (2, "template.typ"),
        (3, "fonts/NotoSansMonoCJKsc-Regular.otf"),
        (4, "licenses/"),
    ] {
        assert_eq!(
            print["contents"][index]["src"],
            workspace.runtime().join(asset).to_string_lossy().as_ref()
        );
    }
    Ok(())
}

#[test]
fn output_release_directory_and_version_follow_cli_and_environment_precedence()
-> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let root = &workspace.root;
    fs::rename(root.join("target/release"), root.join("prebuilt binaries"))?;
    let mut command = package(&workspace, &["print-domjudge", "--ci"]);
    command
        .env("VERSION", "2.10.3~rc.1")
        .env("CARGO_TARGET_DIR", "unused")
        .env("RUST_RELEASE_DIR", "unused/../prebuilt binaries")
        .env("NATSUME_PACKAGE_OUTPUT", "./env out/");
    run(&mut command, 0)?;
    let print = config(&workspace, "print-domjudge")?;
    assert_eq!(print["version"], "2.10.3~rc.1");
    assert_eq!(
        print["contents"][0]["src"],
        root.join("prebuilt binaries/natsume-print-domjudge")
            .to_string_lossy()
            .as_ref()
    );
    run(
        command.args(["--output", "unused/../cli out", "--version=2.10.3-2"]),
        0,
    )?;
    assert_eq!(config(&workspace, "print-domjudge")?["version"], "2.10.3-2");
    assert_eq!(
        fs::read_to_string(root.join("packages.log"))?,
        format!(
            "natsume-print-domjudge {0}/env out/\nnatsume-print-domjudge {0}/cli out/\n",
            root.display()
        )
    );
    fs::create_dir_all(root.join("target/cargo"))?;
    fs::rename(
        root.join("prebuilt binaries"),
        root.join("target/cargo/release"),
    )?;
    run(
        package(&workspace, &["server", "server"]).env("CARGO_TARGET_DIR", "target/cargo"),
        0,
    )?;
    assert_eq!(
        config(&workspace, "server")?["contents"][0]["src"],
        root.join("target/cargo/release/natsume-server")
            .to_string_lossy()
            .as_ref()
    );
    let log = run(&mut package(&workspace, &["client", "--output="]), 0)?;
    assert!(
        log.contains(&format!("Packages: {} (version 2.10.3)", root.display())),
        "{log}"
    );
    Ok(())
}

#[test]
fn ci_accepts_explicit_booleans_without_consuming_package_names() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    for (args, version) in [
        (&["--ci", "client"][..], "2.10.3~ci1"),
        (&["--ci", "true", "client"], "2.10.3~ci1"),
        (&["client", "--ci=false"], "2.10.3"),
        (&["client", "--ci", "false"], "2.10.3"),
        (&["client", "--ci", "--ci=false"], "2.10.3"),
    ] {
        run(&mut package(&workspace, args), 0)?;
        assert_eq!(config(&workspace, "client")?["version"], version);
    }
    Ok(())
}

#[test]
fn invalid_selections_inputs_and_stale_markers_stop_before_any_packaging() -> Result<(), TestError>
{
    let (_directory, workspace) = fixture()?;
    for (args, message) in [
        (
            &["rust"][..],
            "Expected server, client, print-domjudge or all",
        ),
        (
            &["client", "web"],
            "Expected server, client, print-domjudge or all",
        ),
        (
            &["photo-client"],
            "photo-client requires windows; host is linux",
        ),
        (&["--bogus"], "Unknown option: --bogus"),
        (&["--help"], "Unknown option: --help"),
        (
            &["server", "--version", "../bad"],
            "VERSION must be a nonempty Debian package version",
        ),
        (
            &["server", "--version="],
            "VERSION must be a nonempty Debian package version",
        ),
    ] {
        let log = run(&mut package(&workspace, args), 1)?;
        assert!(log.contains(message), "{log}");
    }
    for (key, value, message) in [
        (
            "ARCH",
            "arm64",
            "Package on native amd64; cross packaging is not supported",
        ),
        ("RUST_RELEASE_DIR", "", "RUST_RELEASE_DIR must not be empty"),
        (
            "VERSION",
            "",
            "VERSION must be a nonempty Debian package version",
        ),
    ] {
        let log = run(package(&workspace, &["server"]).env(key, value), 1)?;
        assert!(log.contains(message), "{log}");
    }
    fs::write(
        workspace.root.join("packaging/print-domjudge/template.typ"),
        "changed",
    )?;
    let log = run(&mut package(&workspace, &["all"]), 1)?;
    assert!(
        log.contains("Run cargo xtask prepare print-domjudge before this task"),
        "{log}"
    );
    assert!(!workspace.root.join("dist").exists());
    assert!(!workspace.root.join("scanned.log").exists());
    assert!(!workspace.root.join("packages.log").exists());
    Ok(())
}

#[test]
fn invalid_configuration_and_failed_tools_leave_no_staging_directories() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let manifest = workspace.root.join("packaging/client/nfpm.yaml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest)?.replace("${CADDY_BIN}", "${UNDECLARED_INPUT}"),
    )?;
    let log = run(&mut package(&workspace, &["client"]), 1)?;
    assert!(
        log.contains("Unknown package input: UNDECLARED_INPUT"),
        "{log}"
    );
    script(&workspace.root, "dpkg-shlibdeps", "echo unexpected")?;
    let log = run(&mut package(&workspace, &["server"]), 1)?;
    assert!(log.contains("Unexpected dpkg-shlibdeps output"), "{log}");
    script(&workspace.root, "dpkg-shlibdeps", SHLIBDEPS)?;
    fs::write(workspace.work().join("tools/nfpm"), "#!/bin/sh\nexit 23\n")?;
    let log = run(&mut package(&workspace, &["server"]), 1)?;
    assert!(log.contains("Command failed (exit 23)"), "{log}");
    for entry in fs::read_dir(workspace.work())? {
        let name = entry?.file_name();
        assert!(!name.as_encoded_bytes().starts_with(b"shlibdeps-"));
        assert!(!name.as_encoded_bytes().starts_with(b"nfpm-"));
    }
    assert!(!workspace.root.join("packages.log").exists());
    Ok(())
}

#[test]
fn native_dependencies_bootstrap_without_preparation_and_reject_flags_before_sudo()
-> Result<(), TestError> {
    let (_directory, workspace) = common::fixture()?;
    script(
        &workspace.root,
        "sudo",
        r#"printf '%s\n' "$*" >> calls.log"#,
    )?;
    let native = |args: &[&str]| common::command(&workspace, "native-deps", args);
    run(
        &mut native(&["curl", "pkg-config", "libstdc++6", "libgl1-mesa-dev"]),
        0,
    )?;
    for args in [
        &[][..],
        &["--help"],
        &["--", "curl"],
        &["curl", "--yes"],
        &["Apt"],
        &["../pkg"],
        &["pkg:amd64"],
        &["foo bar"],
        &[""],
    ] {
        let log = run(&mut native(args), 1)?;
        assert!(
            log.contains("Expected Ubuntu package names on Linux"),
            "{log}"
        );
    }
    assert_eq!(
        fs::read_to_string(workspace.root.join("calls.log"))?,
        concat!(
            "apt-get update\n",
            "env DEBIAN_FRONTEND=noninteractive apt-get install --yes --no-install-recommends curl pkg-config libstdc++6 libgl1-mesa-dev\n"
        )
    );
    assert!(!workspace.work().exists());
    Ok(())
}
