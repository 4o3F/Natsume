//! Exercise the offline tasks with isolated preparation markers and fake executables.
#![cfg(unix)]

mod common;

use std::fs;

use tempfile::TempDir;
use xtask::{Workspace, targets::Target};

use common::{TestError, script};

const TOOL: &str = r#"
tool=${0##*/}
root=$NATSUME_XTASK_ROOT
printf '%s %s%s\n' "$tool" "$*" "${SKIA_BINARIES_URL:+|skia}" >> "$root/calls.log"
if [ "$tool" = pnpm ]; then
    test "$PWD" = "$root/web"
else
    test "$PWD" = "$root"
fi
case "$tool" in
    cargo|pnpm|diesel) test "$CARGO_NET_OFFLINE $COREPACK_ENABLE_NETWORK $npm_config_offline" = "true 0 true" ;;
esac
if [ -n "${SKIA_BINARIES_URL:-}" ]; then
    test "$tool" = cargo
    test "$SKIA_BINARIES_URL" = "file://$root/target/build/downloads/skia-binaries-{key}.tar.gz"
fi
case "$tool:$1" in
    cargo:nextest)
        if [ "$2" = --version ]; then
            if [ -f missing-nextest ]; then exit 101; fi
            echo 'cargo-nextest 0.9.150'
        fi ;;
    cargo:run)
        test "$#" = 8
        printf 'export type Example = string' > "$8" ;;
    pnpm:exec)
        test "$#" = 4
        printf ';\n' >> "$4" ;;
    diesel:--database-url)
        case "$5" in
            migration)
                test "$#" = 8
                test ! -e "$2"
                printf '%s' "${8%/migrations}" > "$2" ;;
            print-schema)
                test "$#" = 5
                tree=$(cat "$2")
                test "$4" = "$tree/diesel.toml"
                printf '%s\n' "${tree##*/}" ;;
            *) exit 90 ;;
        esac ;;
    diff:-u)
        test "$#" = 4
        test "$2" = --
        cmp -s "$3" "$4" ;;
esac
"#;

fn fixture(prepared: &[Target]) -> Result<(TempDir, Workspace), TestError> {
    let (directory, workspace) = common::fixture()?;
    for tool in ["cargo", "pnpm", "diesel", "rustfmt", "diff"] {
        script(&workspace.root, tool, TOOL)?;
    }
    if !prepared.is_empty() {
        workspace.record_prepared(prepared)?;
    }
    Ok((directory, workspace))
}

fn run(
    workspace: &Workspace,
    task: &str,
    args: &[&str],
    expected_code: i32,
) -> Result<String, TestError> {
    fs::write(workspace.root.join("calls.log"), "")?;
    let mut command = common::command(workspace, task, args);
    for key in [
        "CARGO_NET_OFFLINE",
        "COREPACK_ENABLE_NETWORK",
        "npm_config_offline",
        "SKIA_BINARIES_URL",
    ] {
        command.env_remove(key);
    }
    let log = common::run(&mut command, expected_code)?;
    if expected_code != 0 {
        assert!(log.contains(&format!("[{task}] FAILED")), "{log}");
        assert!(!log.contains("Preparation is incomplete"), "{log}");
    }
    Ok(log)
}

fn calls(workspace: &Workspace) -> Result<String, TestError> {
    Ok(fs::read_to_string(workspace.root.join("calls.log"))?)
}

#[cfg(target_os = "linux")]
#[test]
fn module_checks_and_tests_leave_web_to_its_own_target() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[Target::Rust])?;
    let server = "-p natsume-server -p natsume-server-setup -p natsume-loadgen";
    run(&workspace, "check", &["server", "server"], 0)?;
    assert_eq!(
        calls(&workspace)?,
        format!("cargo clippy {server} --all-targets --all-features --frozen -- -D warnings\n")
    );
    run(&workspace, "test", &["server"], 0)?;
    assert_eq!(
        calls(&workspace)?,
        format!("cargo test {server} --all-features --frozen\n")
    );

    workspace.record_prepared(&[Target::Web])?;
    fs::remove_file(workspace.ready_path(Target::Rust))?;
    for (task, script) in [("check", "typecheck"), ("test", "test"), ("build", "build")] {
        run(&workspace, task, &["web"], 0)?;
        assert_eq!(calls(&workspace)?, format!("pnpm {script}\n"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn unprepared_targets_stop_before_any_command() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[])?;
    for (task, args) in [
        ("check", &["server"][..]),
        ("check", &["--changed", "crates/natsume-server/src/main.rs"]),
        ("api", &["--check"]),
    ] {
        let log = run(&workspace, task, args, 1)?;
        assert!(
            log.contains(
                "Run cargo xtask prepare rust before this task (inputs are missing or changed)."
            ),
            "{log}"
        );
        assert!(log.contains("Caused by: Could not read"), "{log}");
        assert_eq!(calls(&workspace)?, "");
    }
    workspace.record_prepared(&[Target::Rust, Target::Web])?;
    fs::write(workspace.root.join("web/package.json"), "changed")?;
    for (task, args) in [
        ("check", &["server", "web"][..]),
        ("build", &["server"]),
        ("api", &[]),
    ] {
        let log = run(&workspace, task, args, 1)?;
        assert!(
            log.contains("Run cargo xtask prepare web before this task"),
            "{log}"
        );
        assert!(
            log.contains("Caused by: Preparation fingerprint changed for web"),
            "{log}"
        );
        assert_eq!(calls(&workspace)?, "");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn invalid_selections_and_arguments_report_the_task() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[])?;
    for (task, args, message) in [
        ("check", &["scripts"][..], "Expected all or one or more of:"),
        ("test", &["all", "web"], "Expected all or one or more of:"),
        (
            "build",
            &["print-client"],
            "print-client requires windows; host is linux",
        ),
        (
            "build",
            &["shared"],
            "shared requires supported cross-platform crates and is only for check/test",
        ),
        (
            "check",
            &["server", "--changed", "Cargo.toml"],
            "Invalid command line",
        ),
        ("schema", &["server"], "schema does not accept arguments"),
        ("api", &["--invalid"], "api only accepts --check"),
        ("api", &["--check", "--check"], "api only accepts --check"),
    ] {
        let log = run(&workspace, task, args, 1)?;
        assert!(log.contains(message), "{log}");
        assert_eq!(calls(&workspace)?, "");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn changed_paths_check_only_their_owners_and_skip_empty_selections() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[])?;
    for args in [
        &["--changed"][..],
        &["--changed", "crates/unknown/src/lib.rs"],
    ] {
        run(&workspace, "check", args, 0)?;
        assert_eq!(calls(&workspace)?, "");
    }
    workspace.record_prepared(&[Target::Rust])?;
    run(
        &workspace,
        "check",
        &[
            "--changed",
            "crates/natsume-server/src/main.rs",
            "crates/natsume-print-domjudge/src/compiler.rs",
            "crates/natsume-server/Cargo.toml",
        ],
        0,
    )?;
    assert_eq!(
        calls(&workspace)?,
        "cargo clippy -p natsume-print-domjudge -p natsume-server --all-targets --all-features --frozen -- -D warnings\n"
    );
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn prepare_skia(workspace: &Workspace) -> Result<(), TestError> {
    let downloads = workspace.work().join("downloads");
    fs::create_dir_all(&downloads)?;
    fs::copy(
        workspace.root.join("remote/skia"),
        downloads.join("renamed-skia"),
    )?;
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn changed_client_and_workspace_checks_use_prepared_skia() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[Target::Rust])?;
    let log = run(&workspace, "check", &["--changed", "Cargo.lock"], 1)?;
    assert!(log.contains("prepare the pinned Skia library"), "{log}");
    assert_eq!(calls(&workspace)?, "");
    prepare_skia(&workspace)?;
    for (file, packages) in [
        (
            "crates/natsume-workstation-ipc/src/lib.rs",
            "-p natsume-workstation-ipc",
        ),
        ("Cargo.lock", "--workspace"),
    ] {
        run(&workspace, "check", &["--changed", file], 0)?;
        assert_eq!(
            calls(&workspace)?,
            format!(
                "cargo clippy {packages} --all-targets --all-features --frozen -- -D warnings|skia\n"
            )
        );
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn helper_uses_nextest_and_a_missing_installation_stops_all_tests() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[Target::Rust])?;
    prepare_skia(&workspace)?;
    for (target, packages) in [
        ("rust", "--workspace --exclude natsume-workstation-helper"),
        (
            "client",
            "-p natsume-workstation-daemon -p natsume-workstation-agent -p natsume-workstation-protocol -p natsume-workstation-ipc",
        ),
    ] {
        run(&workspace, "test", &[target], 0)?;
        assert_eq!(
            calls(&workspace)?,
            format!(
                "cargo nextest --version|skia\ncargo test {packages} --all-features --frozen|skia\ncargo nextest run -p natsume-workstation-helper --all-features --frozen|skia\n"
            )
        );
    }
    fs::write(workspace.root.join("missing-nextest"), "")?;
    for target in ["rust", "client"] {
        let log = run(&workspace, "test", &[target], 1)?;
        assert!(log.contains("Helper tests require cargo-nextest. Install it with: cargo install cargo-nextest --version 0.9.150 --locked"), "{log}");
        assert!(
            log.contains("Caused by: Command failed (exit 101): cargo nextest --version"),
            "{log}"
        );
        assert_eq!(calls(&workspace)?, "cargo nextest --version|skia\n");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn shared_crates_follow_package_crates_without_nextest() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[Target::Rust])?;
    run(
        &workspace,
        "test",
        &["shared", "print-domjudge", "shared"],
        0,
    )?;
    assert_eq!(
        calls(&workspace)?,
        "cargo test -p natsume-print-domjudge -p natsume-photo-client -p natsume-photo-protocol -p natsume-print-client -p natsume-print-protocol --all-features --frozen\n"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn package_tests_retain_doctests_and_preparation_requires_the_native_host() -> Result<(), TestError>
{
    let (_directory, workspace) = fixture(&[Target::Rust])?;
    run(&workspace, "test", &["print-domjudge"], 0)?;
    assert_eq!(
        calls(&workspace)?,
        "cargo test -p natsume-print-domjudge --all-features --frozen\n"
    );
    fs::remove_file(workspace.root.join("calls.log"))?;
    let log = common::run(
        &mut common::command(&workspace, "prepare", &["print-client"]),
        1,
    )?;
    assert!(
        log.contains("print-client requires windows; host is linux"),
        "{log}"
    );
    assert!(!workspace.root.join("calls.log").exists());
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn package_builds_select_binaries_and_only_server_implies_web() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[Target::Rust])?;
    run(&workspace, "build", &["print-domjudge"], 0)?;
    assert_eq!(
        calls(&workspace)?,
        "cargo build --release --frozen -p natsume-print-domjudge --bin natsume-print-domjudge\n"
    );
    workspace.record_prepared(&[Target::Web])?;
    run(&workspace, "build", &["server"], 0)?;
    assert_eq!(
        calls(&workspace)?,
        "cargo build --release --frozen -p natsume-server -p natsume-server-setup -p natsume-loadgen --bin natsume-server --bin natsume-server-setup\npnpm build\n"
    );
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn default_build_uses_the_workspace_without_binary_filters() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[Target::Rust, Target::Web])?;
    prepare_skia(&workspace)?;
    for args in [&[][..], &["all"], &["rust", "server"]] {
        run(&workspace, "build", args, 0)?;
        assert_eq!(
            calls(&workspace)?,
            "cargo build --release --frozen --workspace|skia\npnpm build\n"
        );
    }
    Ok(())
}

#[test]
fn api_checks_compare_formatted_output_without_overwriting_local_edits() -> Result<(), TestError> {
    const EXPORT: &str = "cargo run --frozen -p natsume-server --bin export-typescript -- ";
    const TYPES: &str = "web/src/api/generated/types.ts";
    let (_directory, workspace) = fixture(&[Target::Rust, Target::Web])?;
    let path = workspace.root.join(TYPES);
    fs::create_dir_all(workspace.root.join("web/src/api/generated"))?;
    let generated = "export type Example = string;\n";
    for (contents, code) in [(generated, 0), ("// local edit\n", 1)] {
        fs::write(&path, contents)?;
        let log = run(&workspace, "api", &["--check"], code)?;
        if code != 0 {
            assert!(log.contains("Command failed (exit 1): diff -u --"), "{log}");
        }
        assert_eq!(fs::read_to_string(&path)?, contents);
        let calls = calls(&workspace)?;
        let output = calls
            .lines()
            .next()
            .unwrap_or_default()
            .trim_start_matches(EXPORT);
        assert!(
            output.starts_with(&format!("{}/api-", workspace.work().display())),
            "{calls}"
        );
        assert!(output.ends_with("/types.ts"), "{calls}");
        assert_eq!(
            calls,
            format!(
                "{EXPORT}{output}\npnpm exec prettier --write {output}\ndiff -u -- {} {output}\n",
                path.display()
            )
        );
        for entry in fs::read_dir(workspace.work())? {
            assert!(!entry?.file_name().as_encoded_bytes().starts_with(b"api-"));
        }
    }

    run(&workspace, "api", &[], 0)?;
    assert_eq!(fs::read_to_string(&path)?, generated);
    assert_eq!(
        calls(&workspace)?,
        format!(
            "{EXPORT}{TYPES}\npnpm exec prettier --write {}\n",
            path.display()
        )
    );
    Ok(())
}

#[test]
fn schema_compares_both_migration_trees_and_reports_differences() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[])?;
    let base = workspace.root.join("crates/natsume-server/diesel");
    for tree in ["business", "journal"] {
        fs::create_dir_all(base.join(tree))?;
        fs::write(base.join(tree).join("schema.rs"), format!("{tree}\n"))?;
    }

    let journal = base.join("journal/schema.rs");
    for code in [0, 1] {
        if code == 1 {
            fs::write(&journal, "local change")?;
        }
        let log = run(&workspace, "schema", &[], code)?;
        if code == 1 {
            assert!(log.contains("Command failed (exit 1): diff -u --"), "{log}");
            assert_eq!(fs::read_to_string(&journal)?, "local change");
        }
        let calls = calls(&workspace)?;
        let mut lines = calls.lines();
        assert_eq!(lines.next(), Some("rustfmt --version"));
        let mut directories = Vec::new();
        for tree in ["business", "journal"] {
            let source = base.join(tree);
            let source = source.display();
            let migration = lines.next().unwrap_or_default();
            let directory = migration
                .trim_start_matches("diesel --database-url ")
                .split("/schema.sqlite3")
                .next()
                .unwrap_or_default();
            assert!(
                directory.starts_with(&format!("{}/schema-", workspace.work().display())),
                "{calls}"
            );
            assert!(!directories.contains(&directory));
            directories.push(directory);
            let database = format!("{directory}/schema.sqlite3");
            assert_eq!(
                migration,
                format!(
                    "diesel --database-url {database} --config-file /dev/null migration run --migration-dir {source}/migrations"
                )
            );
            assert_eq!(lines.next(), Some(format!("diesel --database-url {database} --config-file {source}/diesel.toml print-schema").as_str()));
            assert_eq!(
                lines.next(),
                Some(format!("diff -u -- {directory}/schema.rs {source}/schema.rs").as_str())
            );
        }
        assert_eq!(lines.next(), None);
        assert_eq!(fs::read_dir(workspace.work())?.count(), 0);
    }
    Ok(())
}

#[test]
fn schema_stops_when_rustfmt_is_missing() -> Result<(), TestError> {
    let (_directory, workspace) = fixture(&[])?;
    script(&workspace.root, "rustfmt", &format!("{TOOL}\nexit 127"))?;
    let log = run(&workspace, "schema", &[], 1)?;
    assert!(
        log.contains("Command failed (exit 127): rustfmt --version"),
        "{log}"
    );
    assert_eq!(calls(&workspace)?, "rustfmt --version\n");
    Ok(())
}
