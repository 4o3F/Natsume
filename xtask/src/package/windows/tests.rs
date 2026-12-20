use std::{fs, io, path::PathBuf};

use snafu::{OptionExt as _, Snafu};
use tempfile::{TempDir, tempdir};

use super::{Package, WindowsError, entries, stage, verify};
use crate::{
    Workspace,
    package::portable_version,
    readiness::{ReadinessError, sha256},
    targets::{PackageFormat, Target},
};

#[derive(Debug, Snafu)]
enum TestError {
    #[snafu(context(false))]
    Fixture { source: io::Error },
    #[snafu(context(false))]
    Windows { source: WindowsError },
    #[snafu(context(false))]
    Readiness { source: ReadinessError },
    #[snafu(display("Expected a ZIP definition for {target}"))]
    NotZip { target: Target },
}

#[test]
fn portable_versions_preserve_semver_and_reject_debian_and_unsafe_names() {
    for version in [
        "2.10.3",
        "2.10.3-rc.1",
        "2.10.3-ci.1",
        "2.10.3+build.1",
        "0.0.0-0.0x+01",
        "18446744073709551616.0.0",
    ] {
        assert!(portable_version(version), "{version}");
    }
    for version in [
        "",
        "2.10.3~rc.1",
        "1:2.10.3",
        "../2.10.3",
        "02.10.3",
        "2.10.3-01",
        "2.10.3-rc..1",
        "2.10.3/other",
        "2.10.3\n",
        "1.0",
        "1.2.3+",
        "1.2.3+a+b",
    ] {
        assert!(!portable_version(version), "{version:?}");
    }
}

fn executable(machine: u16) -> [u8; 128] {
    let mut bytes = [0; 128];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[0x3c..0x40].copy_from_slice(&64_u32.to_le_bytes());
    bytes[64..68].copy_from_slice(b"PE\0\0");
    bytes[68..70].copy_from_slice(&machine.to_le_bytes());
    bytes[88..90].copy_from_slice(&0x20b_u16.to_le_bytes());
    bytes
}

fn fixture() -> Result<(TempDir, Workspace), TestError> {
    let directory = tempdir()?;
    let root = directory.path();
    fs::create_dir(root.join("release"))?;
    fs::write(root.join("LICENSE"), "project license")?;
    for (path, text) in [
        ("packaging/print-client", "print readme"),
        ("crates/natsume-photo-client/backend", "photo readme"),
    ] {
        fs::create_dir_all(root.join(path))?;
        fs::write(root.join(path).join("README.md"), text)?;
    }
    let workspace = Workspace {
        root: root.to_owned(),
    };
    Ok((directory, workspace))
}

fn staged(workspace: &Workspace, target: Target) -> Result<PathBuf, TestError> {
    let definition = target.package().context(NotZipSnafu { target })?;
    let PackageFormat::Zip { readme } = definition.format else {
        return NotZipSnafu { target }.fail();
    };
    let package = Package {
        workspace,
        version: "2.10.3-rc.1".to_owned(),
        release: workspace.root.join("release"),
        output: workspace.root.join("out"),
    };
    let directory = package.output.join(target.as_str());
    stage(&package, definition, readme, &directory)?;
    Ok(directory)
}

#[test]
fn staging_includes_only_declared_executables_public_docs_metadata_and_checksums()
-> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let release = workspace.root.join("release");
    for file in ["client.toml", "state.jsonl", "credentials.txt", "other.exe"] {
        fs::write(release.join(file), "must not be packaged")?;
    }
    for (target, readme) in [
        (Target::PrintClient, "print readme"),
        (Target::PhotoClient, "photo readme"),
    ] {
        let binary = format!("natsume-{target}.exe");
        fs::write(release.join(&binary), executable(0x8664))?;
        let staged = staged(&workspace, target)?;
        assert_eq!(
            entries(&staged)?,
            [
                "LICENSE",
                "README.md",
                "SHA256SUMS",
                &binary,
                "package.json"
            ]
        );
        assert_eq!(
            fs::read_to_string(staged.join("LICENSE"))?,
            "project license"
        );
        assert_eq!(fs::read_to_string(staged.join("README.md"))?, readme);
        assert_eq!(fs::read(staged.join(&binary))?, executable(0x8664));
        assert_eq!(
            fs::read_to_string(staged.join("package.json"))?,
            format!(
                r#"{{
  "name": "natsume-{target}",
  "version": "2.10.3-rc.1",
  "platform": "windows",
  "architecture": "amd64",
  "binaries": [
    "{binary}"
  ]
}}
"#
            )
        );
        let checksums = fs::read_to_string(staged.join("SHA256SUMS"))?;
        let files = ["LICENSE", "README.md", &binary, "package.json"];
        assert_eq!(checksums.lines().count(), files.len());
        for (line, name) in checksums.lines().zip(files) {
            assert_eq!(line, format!("{}  {name}", sha256(&staged.join(name))?));
        }
    }
    Ok(())
}

#[test]
fn staging_rejects_missing_non_windows_and_wrong_architecture_binaries() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let binary = workspace.root.join("release/natsume-print-client.exe");
    let stage_print = || staged(&workspace, Target::PrintClient);
    assert!(stage_print().is_err());
    let mut invalid_offset = executable(0x8664);
    invalid_offset[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut pe32 = executable(0x8664);
    pe32[89] = 1;
    for bytes in [
        &b"ELF fixture"[..],
        &executable(0xaa64),
        &invalid_offset,
        &pe32,
        &executable(0x8664)[..89],
    ] {
        fs::write(&binary, bytes)?;
        assert!(matches!(
            stage_print(),
            Err(TestError::Windows {
                source: WindowsError::InvalidExecutable { .. }
            })
        ));
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn staging_rejects_symlink_inputs() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    fs::write(workspace.root.join("another.exe"), executable(0x8664))?;
    std::os::unix::fs::symlink(
        "../another.exe",
        workspace.root.join("release/natsume-print-client.exe"),
    )?;
    assert!(matches!(
        staged(&workspace, Target::PrintClient),
        Err(TestError::Windows {
            source: WindowsError::InvalidInput { .. }
        })
    ));
    Ok(())
}

#[test]
fn round_trip_checks_names_and_bytes() -> Result<(), TestError> {
    let (_directory, workspace) = fixture()?;
    let source = workspace.root.join("release");
    let restored = workspace.root.join("verified");
    fs::create_dir(&restored)?;
    fs::write(source.join("file"), "original")?;
    assert!(matches!(
        verify(&source, &restored),
        Err(WindowsError::FileList)
    ));
    fs::write(restored.join("file"), "modified")?;
    assert!(
        matches!(verify(&source, &restored), Err(WindowsError::Changed { name }) if name == "file")
    );
    fs::write(restored.join("file"), "original")?;
    verify(&source, &restored)?;
    Ok(())
}
