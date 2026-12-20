//! Verify release inputs and tool invocations without contacting GitHub.
#![cfg(unix)]

mod common;

use std::{fs, process::Command};

use common::{TestError, run, script};
use tempfile::TempDir;
use xtask::{
    Workspace,
    readiness::sha256,
    targets::{PACKAGE_TARGETS, PackageFormat},
};

fn release(workspace: &Workspace, args: &[&str]) -> Command {
    let mut command = common::command(workspace, "release", args);
    command
        .env_remove("RELEASE_TAG")
        .env_remove("RELEASE_VERSION")
        .env_remove("PACKAGE_VERSION")
        .env_remove("PRERELEASE")
        .env("GITHUB_OUTPUT", workspace.root.join("outputs"))
        .env("GH_TOKEN", "fixture-token")
        .env("GH_REPO", "fixture/repo");
    command
}

#[test]
fn version_appends_debian_and_portable_versions_only_for_valid_tags() -> Result<(), TestError> {
    let (_directory, workspace) = common::fixture()?;
    let path = workspace.root.join("outputs");
    fs::write(&path, "existing=value\n")?;
    let mut command = release(&workspace, &["version"]);
    for tag in ["v2.10.3", "v2.10.3-rc.1", "v0.0.0-alpha-beta.0"] {
        run(command.env("RELEASE_TAG", tag), 0)?;
    }
    let expected = concat!(
        "existing=value\n",
        "package_version=2.10.3\nrelease_version=2.10.3\nprerelease=false\n",
        "package_version=2.10.3~rc.1\nrelease_version=2.10.3-rc.1\nprerelease=true\n",
        "package_version=0.0.0~alpha-beta.0\nrelease_version=0.0.0-alpha-beta.0\nprerelease=true\n",
    );
    assert_eq!(fs::read_to_string(&path)?, expected);
    for tag in [
        "v02.10.3",
        "v2.10.3-01",
        "v2.10.3+build.1",
        "2.10.3",
        "v2.10.3-rc..1",
        "v2.10.3\n",
    ] {
        let log = run(command.env("RELEASE_TAG", tag), 1)?;
        assert!(log.contains("Expected vMAJOR.MINOR.PATCH or vMAJOR.MINOR.PATCH-prerelease without leading zeroes"), "{log}");
        assert_eq!(fs::read_to_string(&path)?, expected, "{tag:?}");
    }
    Ok(())
}

#[test]
fn release_requires_the_exact_arguments_and_nonempty_inputs() -> Result<(), TestError> {
    let (_directory, workspace) = common::fixture()?;
    for args in [
        &[][..],
        &["version", "extra"],
        &["version", "--"],
        &["publish"],
        &["publish", "a", "b"],
        &["unknown"],
    ] {
        let log = run(&mut release(&workspace, args), 1)?;
        assert!(
            log.contains("Expected version or publish <package-directory>"),
            "{log}"
        );
    }
    let mut command = release(&workspace, &["version"]);
    assert!(run(&mut command, 1)?.contains("Missing release input: RELEASE_TAG"));
    assert!(
        run(
            command
                .env("RELEASE_TAG", "v2.10.3")
                .env("GITHUB_OUTPUT", ""),
            1
        )?
        .contains("Missing release input: GITHUB_OUTPUT")
    );
    assert!(!workspace.root.join("outputs").exists());
    Ok(())
}

const DEB: &str = r#"
test "$PWD" = "$NATSUME_XTASK_ROOT/packages"
test "$#" = 3
test "$1" = --field
printf '%s\n' "$*" >> queries.log
sed -n "s/^$3: //p" "$2"
"#;

const UNZIP: &str = r#"
test "$PWD" = "$NATSUME_XTASK_ROOT/packages"
test -f "$2"
printf '%s\n' "$*" >> queries.log
case "$1" in
    -t) test "$#" = 2; test "$(cat "$2")" != corrupt ;;
    -p) test "$#" = 3; test "$3" = package.json; cat "$2" ;;
    *) exit 90 ;;
esac
"#;

const GH: &str = r#"
test "$PWD" = "$NATSUME_XTASK_ROOT/packages"
test "$GH_REPO" = fixture/repo
test "$GH_TOKEN" = fixture-token
test -s SHA256SUMS
printf '%s\n' "$@" > gh-args.txt
"#;

fn fixture() -> Result<(TempDir, Workspace), TestError> {
    let (directory, workspace) = common::fixture()?;
    fs::create_dir(workspace.root.join("packages"))?;
    script(&workspace.root, "dpkg-deb", DEB)?;
    script(&workspace.root, "unzip", UNZIP)?;
    script(&workspace.root, "gh", GH)?;
    Ok((directory, workspace))
}

fn publish(workspace: &Workspace, version: &str, debian: &str) -> Command {
    let mut command = release(workspace, &["publish", "packages"]);
    command
        .env("RELEASE_TAG", format!("v{version}"))
        .env("RELEASE_VERSION", version)
        .env("PACKAGE_VERSION", debian)
        .env("PRERELEASE", (version != debian).to_string());
    command
}

fn packages(workspace: &Workspace, version: &str, debian: &str) -> Result<Vec<String>, TestError> {
    let mut assets = Vec::new();
    for package in PACKAGE_TARGETS {
        let name = format!("natsume-{}", package.target);
        let (filename, contents) = match package.format {
            PackageFormat::Deb => (
                format!("{name}_{debian}_amd64.deb"),
                format!("Package: {name}\nVersion: {debian}\nArchitecture: amd64\n"),
            ),
            PackageFormat::Zip { .. } => (
                format!("{name}_{version}_windows_amd64.zip"),
                serde_json::json!({"name": name, "version": version, "platform":"windows", "architecture":"amd64"}).to_string(),
            ),
        };
        fs::write(workspace.root.join("packages").join(&filename), contents)?;
        assets.push(filename);
    }
    Ok(assets)
}

#[test]
fn publish_collects_every_declared_package_in_order_and_uploads_matching_checksums()
-> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let directory = workspace.root.join("packages");
    for (version, debian, flags) in [
        (
            "2.10.3-rc.1",
            "2.10.3~rc.1",
            "--prerelease\n--latest=false\n",
        ),
        ("2.10.3", "2.10.3", ""),
    ] {
        let assets = packages(&workspace, version, debian)?;
        let log = run(&mut publish(&workspace, version, debian), 0)?;
        assert!(!log.contains("fixture-token"));
        assert_eq!(
            fs::read_to_string(directory.join("gh-args.txt"))?,
            format!(
                "release\ncreate\nv{version}\n{}\nSHA256SUMS\n--verify-tag\n--generate-notes\n--title\nv{version}\n{flags}",
                assets.join("\n")
            )
        );
        let checksums = fs::read_to_string(directory.join("SHA256SUMS"))?;
        assert_eq!(checksums.lines().count(), assets.len());
        for (entry, name) in checksums.lines().zip(assets) {
            assert_eq!(
                entry,
                format!("{}  {name}", sha256(&directory.join(&name))?)
            );
        }
    }
    Ok(())
}

#[test]
fn publish_checks_all_step_outputs_before_running_tools() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    for key in ["PACKAGE_VERSION", "RELEASE_VERSION", "PRERELEASE"] {
        let mut command = publish(&workspace, "2.10.3-rc.1", "2.10.3~rc.1");
        let log = run(command.env_remove(key), 1)?;
        assert!(
            log.contains(&format!("Missing release input: {key}")),
            "{log}"
        );
        let log = run(command.env(key, "wrong"), 1)?;
        assert!(
            log.contains(&format!(
                "Release {} does not match the tag",
                key.to_ascii_lowercase()
            )),
            "{log}"
        );
    }
    assert_eq!(fs::read_dir(workspace.root.join("packages"))?.count(), 0);
    Ok(())
}

#[test]
fn publish_refuses_mismatched_debs_and_missing_corrupt_or_mismatched_windows_packages()
-> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let directory = workspace.root.join("packages");
    packages(&workspace, "2.10.3-rc.1", "2.10.3~rc.1")?;
    let mut command = publish(&workspace, "2.10.3-rc.1", "2.10.3~rc.1");
    let deb = directory.join("natsume-server_2.10.3~rc.1_amd64.deb");
    let original = fs::read_to_string(&deb)?;
    for field in ["Package", "Version", "Architecture"] {
        fs::write(
            &deb,
            original.replace(&format!("{field}: "), &format!("{field}: bad-")),
        )?;
        let log = run(&mut command, 1)?;
        assert!(
            log.contains(&format!("Debian {field} mismatch: natsume-server_")),
            "{log}"
        );
    }
    fs::write(&deb, original)?;
    let zip = directory.join("natsume-print-client_2.10.3-rc.1_windows_amd64.zip");
    let original = fs::read_to_string(&zip)?;
    for field in ["natsume-print-client", "2.10.3-rc.1", "windows", "amd64"] {
        fs::write(&zip, original.replace(field, "wrong"))?;
        let log = run(&mut command, 1)?;
        assert!(log.contains("Windows package metadata mismatch:"), "{log}");
    }
    fs::write(&zip, "bad json")?;
    let log = run(&mut command, 1)?;
    assert!(
        log.contains("Could not parse package.json") && log.contains("Caused by:"),
        "{log}"
    );
    fs::write(&zip, "corrupt")?;
    assert!(run(&mut command, 1)?.contains("unzip -t natsume-print-client_"));
    fs::remove_file(zip)?;
    assert!(run(&mut command, 1)?.contains("unzip -t natsume-print-client_"));
    for file in ["gh-args.txt", "SHA256SUMS"] {
        assert!(!directory.join(file).exists());
    }
    Ok(())
}
