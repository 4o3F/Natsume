//! Exercise the CLI with a private workspace and executable search path per test.
#![cfg(all(unix, target_os = "linux", target_arch = "x86_64"))]

mod common;

use std::{fs, os::unix::fs::PermissionsExt as _, process::Command};

use tempfile::TempDir;
use xtask::{
    Workspace,
    assets::{AssetError, skia_environment},
    readiness::sha256,
    targets::Target,
};

use common::{TestError, script};

const CURL: &str = r#"
test "$1 $2 $3 $4 $5 $6 $7 $8" = "--fail --silent --show-error --location --proto =https --proto-redir =https"
shift 8
case "$1" in
    --retry)
        test "$1 $2 $3 $4 $5 $6 $7" = "--retry 3 --retry-all-errors --connect-timeout 10 --max-time 90"
        shift 7
        test "$(dirname "$3")" = "$PWD/target/build/downloads"
        ;;
    --connect-timeout)
        test "$1 $2 $3 $4 $5 $6 $7 $8" = "--connect-timeout 10 --max-time 30 --retry 2 --max-filesize 2097152"
        shift 8
        ;;
    *) exit 90 ;;
esac
test "$#" = 3
test "$2" = --output
printf '%s\n' "$1" >> curl.log
case "$1" in
    https://assets.invalid/*) cp "remote/$(basename "$1")" "$3" ;;
    https://api.gravatar.com/v3/profiles/4o3f)
        printf '%s' '{"avatar_url":"https://img.gravatar.com/avatar/id?old#fragment"}' > "$3" ;;
    'https://img.gravatar.com/avatar/id?s=512&d=404') cp remote/avatar.png "$3" ;;
    *) exit 91 ;;
esac
"#;

const TAR: &str = r#"
test "$#" = 6
test "$1 $3 $5" = "-xf -C --no-same-owner"
test "$(dirname "$4")" = "$PWD/target/build"
case "$(cat "$2"):$6" in
    nfpm:nfpm | caddy:caddy | caddy:LICENSE | skia:skia-binaries/LICENSE_SKIA) ;;
    typst:typst-x86_64-unknown-linux-musl/*) ;;
    *) exit 92 ;;
esac
mkdir -p "$(dirname "$4/$6")"
printf '%s' "$(basename "$6")" > "$4/$6"
"#;

const AVATAR: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 0,
    0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn fixture() -> Result<(TempDir, Workspace), TestError> {
    let (directory, workspace) = common::fixture()?;
    let root = &workspace.root;
    fs::write(root.join("remote/avatar.png"), AVATAR)?;
    script(root, "curl", CURL)?;
    script(root, "tar", TAR)?;
    script(root, "cargo", r#"printf '%s\n' "$*" >> cargo.log"#)?;
    script(root, "pnpm", r#"printf '%s\n' "$*" >> pnpm.log"#)?;
    Ok((directory, workspace))
}

fn command(workspace: &Workspace, args: &[&str]) -> Command {
    common::command(workspace, "prepare", args)
}

fn run(command: &mut Command, expected_code: i32) -> Result<String, TestError> {
    let log = common::run(command, expected_code)?;
    if expected_code != 0 {
        assert!(log.contains("[prepare] FAILED"), "{log}");
        assert!(!log.contains("Prepared:"), "{log}");
        assert!(log.trim_end().ends_with("Preparation is incomplete. Do not continue with offline checks or builds. Fix the error above, then rerun the same prepare command."), "{log}");
    }
    Ok(log)
}

#[test]
fn help_and_invalid_targets_never_start_preparation() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let help = run(&mut command(&workspace, &["rust", "--help"]), 0)?;
    assert!(help.contains("Usage: cargo xtask prepare"), "{help}");
    for args in [&["scripts"][..], &["all", "web"], &["--invalid"]] {
        run(&mut command(&workspace, args), 1)?;
    }
    assert!(!workspace.work().try_exists()?);
    assert!(!workspace.root.join("cargo.log").try_exists()?);
    Ok(())
}

#[test]
fn failed_fetch_reports_the_command_and_clears_selected_markers() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    workspace.record_prepared(&[Target::Shared, Target::Rust, Target::Web])?;
    let deno = workspace.work().join("prepared-rust");
    fs::write(&deno, "Deno marker")?;
    script(
        &workspace.root,
        "cargo",
        r"
test ! -e target/build/xtask-prepared-shared
test ! -e target/build/xtask-prepared-rust
echo 'fixture: rsproxy-sparse cannot resolve the locked package' >&2
exit 23",
    )?;
    let log = run(&mut command(&workspace, &["rust", "shared"]), 1)?;
    for expected in [
        "rsproxy-sparse",
        "Rust dependency preparation failed",
        "Cargo.lock",
        "Caused by: Command failed (exit 23): cargo fetch --locked",
        &format!("Working directory: {}", workspace.root.display()),
    ] {
        assert!(log.contains(expected), "missing {expected} in {log}");
    }
    for target in [Target::Shared, Target::Rust] {
        assert!(!workspace.ready_path(target).try_exists()?);
    }
    workspace.require_prepared(&[Target::Web])?;
    assert_eq!(fs::read_to_string(deno)?, "Deno marker");
    Ok(())
}

#[test]
fn shared_fetches_rust_without_delivery_assets() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let log = run(&mut command(&workspace, &["shared"]), 0)?;
    assert!(log.contains("Prepared: shared, rust"), "{log}");
    workspace.require_prepared(&[Target::Shared, Target::Rust])?;
    assert_eq!(
        fs::read_to_string(workspace.root.join("cargo.log"))?,
        "fetch --locked\n"
    );
    for path in [
        "downloads",
        "tools",
        "author-avatar.png",
        "xtask-prepared-scripts",
    ] {
        assert!(!workspace.work().join(path).try_exists()?, "{path}");
    }
    Ok(())
}

#[test]
fn failure_while_recording_readiness_removes_partial_markers() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    fs::remove_file(workspace.root.join("web/package.json"))?;
    let log = run(&mut command(&workspace, &["shared", "web"]), 1)?;
    assert!(log.contains("web/package.json"), "{log}");
    for target in [Target::Shared, Target::Rust, Target::Web] {
        assert!(!workspace.ready_path(target).try_exists()?);
    }
    Ok(())
}

#[test]
fn server_checks_arch_and_installs_web_with_prebuilt_rust() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let mut server = command(&workspace, &["server"]);
    let log = run(server.env("ARCH", "arm64"), 1)?;
    assert!(
        log.contains("Package preparation requires native amd64"),
        "{log}"
    );
    let log = run(server.env("ARCH", "amd64").env("RUST_RELEASE_DIR", ""), 1)?;
    assert!(log.contains("RUST_RELEASE_DIR must not be empty"), "{log}");
    assert!(!workspace.work().try_exists()?);
    let log = run(server.env("RUST_RELEASE_DIR", "release"), 0)?;
    assert!(log.contains("Prepared: server, web"), "{log}");
    assert_eq!(
        fs::read_to_string(workspace.root.join("web/pnpm.log"))?,
        "install --frozen-lockfile\n"
    );
    assert_eq!(
        fs::read_to_string(workspace.root.join("curl.log"))?,
        "https://assets.invalid/nfpm\n"
    );
    assert!(!workspace.root.join("cargo.log").try_exists()?);
    assert!(!workspace.ready_path(Target::Rust).try_exists()?);
    workspace.require_prepared(&[Target::Server, Target::Web])?;
    Ok(())
}

#[test]
fn downloaded_skia_is_verified_before_reuse_by_offline_builds() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    assert!(matches!(
        skia_environment(&workspace),
        Err(AssetError::SkiaNotPrepared)
    ));
    let mut rust = command(&workspace, &["rust"]);
    run(&mut rust, 0)?;
    let downloads = workspace.work().join("downloads");
    let archive = downloads.join("renamed-skia");
    assert_eq!(
        skia_environment(&workspace)?,
        [(
            "SKIA_BINARIES_URL".to_owned(),
            format!(
                "file://{}/skia-binaries-{{key}}.tar.gz",
                downloads.display()
            ),
        )]
    );
    script(&workspace.root, "curl", "exit 99")?;
    run(&mut rust, 0)?;
    fs::write(&archive, "corrupt")?;
    assert!(matches!(
        skia_environment(&workspace),
        Err(AssetError::SkiaNotPrepared)
    ));
    let log = run(&mut rust, 1)?;
    assert!(
        log.contains("Checksum mismatch: renamed-skia; remove the corrupt cache explicitly."),
        "{log}"
    );
    assert_eq!(fs::read_to_string(&archive)?, "corrupt");
    assert!(!workspace.ready_path(Target::Rust).try_exists()?);
    Ok(())
}

#[test]
fn mismatched_skia_version_stops_before_download() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    fs::write(
        workspace.root.join("Cargo.lock"),
        "name = \"skia-bindings\"\nversion = \"2.0\"",
    )?;
    let log = run(&mut command(&workspace, &["rust"]), 1)?;
    assert!(
        log.contains("Update packaging/manifest.json for the locked Skia version"),
        "{log}"
    );
    assert!(!workspace.work().join("downloads").try_exists()?);
    assert!(matches!(
        skia_environment(&workspace),
        Err(AssetError::SkiaVersion)
    ));
    Ok(())
}

#[test]
fn checksum_or_curl_failure_leaves_no_partial_download() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let downloads = workspace.work().join("downloads");
    let mut rust = command(&workspace, &["rust"]);
    fs::write(workspace.root.join("remote/skia"), "wrong")?;
    let log = run(&mut rust, 1)?;
    assert!(log.contains("Checksum mismatch: renamed-skia"), "{log}");
    assert!(!log.contains("remove the corrupt cache"), "{log}");
    assert_eq!(fs::read_dir(&downloads)?.count(), 0);
    script(&workspace.root, "curl", "exit 22")?;
    let log = run(&mut rust, 1)?;
    assert!(log.contains("Command failed (exit 22): curl"), "{log}");
    assert_eq!(fs::read_dir(downloads)?.count(), 0);
    Ok(())
}

#[test]
fn rejects_symlink_archive_members_and_cleans_extraction_directory() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    script(&workspace.root, "tar", r#"ln -s "$2" "$4/$6""#)?;
    let log = run(&mut command(&workspace, &["print-domjudge"]), 1)?;
    assert!(
        log.contains("Expected a regular archive member: nfpm"),
        "{log}"
    );
    assert!(workspace.work().join("downloads").is_dir());
    assert_eq!(fs::read_dir(workspace.work())?.count(), 1);
    Ok(())
}

#[test]
fn client_notices_avatar_and_renamed_print_inputs_are_installed() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let work = workspace.work();
    let runtime = workspace.runtime();
    let font = runtime.join("fonts/NotoSansMonoCJKsc-Regular.otf");
    fs::create_dir_all(runtime.join("fonts"))?;
    let log = run(&mut command(&workspace, &["client", "print-domjudge"]), 0)?;
    workspace.require_prepared(&[Target::Client, Target::PrintDomjudge, Target::Rust])?;
    for (path, expected, mode) in [
        (work.join("tools/nfpm"), "nfpm", 0o755),
        (work.join("tools/caddy"), "caddy", 0o755),
        (work.join("licenses/client/Caddy-LICENSE"), "LICENSE", 0o644),
        (
            work.join("licenses/client/Skia-LICENSE"),
            "LICENSE_SKIA",
            0o644,
        ),
        (runtime.join("typst"), "typst", 0o755),
        (runtime.join("licenses/Typst-LICENSE"), "LICENSE", 0o644),
        (runtime.join("licenses/Typst-NOTICE"), "NOTICE", 0o644),
    ] {
        assert_eq!(fs::read_to_string(&path)?, expected, "{path:?}");
        assert_eq!(
            fs::metadata(&path)?.permissions().mode() & 0o777,
            mode,
            "{path:?}"
        );
    }
    let avatar = work.join("author-avatar.png");
    assert_eq!(fs::read(&avatar)?, AVATAR);
    assert_eq!(fs::metadata(&avatar)?.permissions().mode() & 0o777, 0o644);
    assert!(
        log.contains(&format!(
            "Author avatar: {} (SHA-256 {})",
            avatar.display(),
            sha256(&avatar)?
        )),
        "{log}"
    );
    fs::write(&font, "stale")?;
    script(&workspace.root, "curl", "exit 99")?;
    run(&mut command(&workspace, &["print-domjudge"]), 0)?;
    assert_eq!(fs::read_to_string(font)?, "font");
    assert!(!runtime.join("fonts/renamed-font").try_exists()?);
    assert_eq!(
        fs::read_to_string(runtime.join("licenses/Noto-OFL.txt"))?,
        "font_license"
    );
    assert_eq!(fs::read_to_string(runtime.join("template.typ"))?, "fixture");
    assert_eq!(log.matches("https://assets.invalid/nfpm").count(), 1);
    assert_eq!(log.matches("https://assets.invalid/skia").count(), 1);
    Ok(())
}

#[test]
fn rejects_unverified_executables() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    script(
        &workspace.root,
        "tar",
        &format!("{TAR}\nprintf bad > \"$4/$6\""),
    )?;
    for (target, tool) in [("client", "Caddy"), ("print-domjudge", "Typst")] {
        let log = run(&mut command(&workspace, &[target]), 1)?;
        assert!(
            log.contains(&format!("{tool} executable checksum mismatch")),
            "{log}"
        );
        assert!(!workspace.ready_path(Target::Rust).try_exists()?);
    }
    Ok(())
}

#[test]
fn invalid_png_preserves_previous_avatar_and_cleans_up() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    fs::create_dir_all(workspace.work())?;
    let avatar = workspace.work().join("author-avatar.png");
    fs::write(&avatar, "previous")?;
    for bytes in [&AVATAR[1..], &AVATAR[..AVATAR.len() - 1]] {
        fs::write(workspace.root.join("remote/avatar.png"), bytes)?;
        let log = run(&mut command(&workspace, &["client"]), 1)?;
        assert!(
            log.contains("Expected a complete 512 x 512 PNG avatar"),
            "{log}"
        );
        assert_eq!(fs::read_to_string(&avatar)?, "previous");
        assert!(!workspace.ready_path(Target::Client).try_exists()?);
        for entry in fs::read_dir(workspace.work())? {
            assert!(!entry?.file_name().as_encoded_bytes().starts_with(b".tmp"));
        }
    }
    Ok(())
}
