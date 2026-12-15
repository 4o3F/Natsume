//! Publish one file in a directory already checked by the caller.

use std::{
    fs::{self, File, Metadata},
    io::{self, Write as _},
    os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    path::Path,
};

use natsume_workstation_ipc::ResourceControlError;
use rustix::fs::{Mode, OFlags};
use snafu::{OptionExt as _, ResultExt as _, Snafu, ensure};
use tempfile::NamedTempFile;

use crate::session::{rejected, unavailable};

#[derive(Clone, Copy)]
pub(super) enum Record<'a> {
    Runtime,
    Marker,
    Worker,
    Home,
    Gateway(Option<&'a Metadata>),
}

#[derive(Debug, Snafu)]
enum Error {
    #[snafu(display("privileged file publication failed: {}", source.kind()))]
    Io { source: io::Error },
    #[snafu(display("privileged temporary file is unsafe"))]
    Unsafe,
}

fn discard_unfinished(path: &Path, record: Record<'_>) -> Result<(), Error> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(Error::Io { source }),
    };
    // Older boot, waiting and Home markers may have been created with mode 0644.
    let forbidden = match record {
        Record::Runtime | Record::Worker => 0o077,
        _ => 0o022,
    };
    ensure!(
        metadata.is_file()
            && metadata.uid() == rustix::process::geteuid().as_raw()
            && metadata.nlink() == 1
            && metadata.mode() & forbidden == 0,
        UnsafeSnafu
    );
    fs::remove_file(path).context(IoSnafu)
}

fn boundary(result: Result<(), Error>) -> Result<(), ResourceControlError> {
    result.map_err(|error| {
        tracing::warn!(%error, "privileged file update failed");
        match error {
            Error::Unsafe => rejected("privileged temporary file is unsafe"),
            Error::Io { .. } => unavailable("privileged file cannot be published"),
        }
    })
}

/// Only the exclusive admission lock excludes all concurrent worker publishers.
pub(super) fn discard_worker(path: &Path) -> Result<(), ResourceControlError> {
    boundary(discard_unfinished(path, Record::Worker))
}

pub(super) fn write(
    target: &Path,
    content: &[u8],
    record: Record<'_>,
) -> Result<(), ResourceControlError> {
    boundary(publish(target, content, record))
}

fn publish(target: &Path, content: &[u8], record: Record<'_>) -> Result<(), Error> {
    let parent = target.parent().context(UnsafeSnafu)?;
    let directory = File::from(
        rustix::fs::open(
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)
        .context(IoSnafu)?,
    );
    let mut builder = tempfile::Builder::new();
    let pending;
    if matches!(record, Record::Gateway(_)) {
        builder.prefix(".natsume-gateway-");
    } else {
        pending = target.with_extension(if matches!(record, Record::Home) {
            "tmp"
        } else {
            "pending"
        });
        if !matches!(record, Record::Worker) {
            discard_unfinished(&pending, record)?;
        }
        builder
            .prefix(pending.file_name().context(UnsafeSnafu)?)
            .rand_bytes(0);
    }
    let mut temporary = builder
        .make_in(parent, |path| {
            rustix::fs::open(
                path,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map(File::from)
            .map_err(io::Error::from)
        })
        .context(IoSnafu)?;
    let file = temporary.as_file();
    let mode = match record {
        Record::Gateway(Some(metadata)) => {
            rustix::fs::fchown(
                file,
                Some(rustix::process::Uid::from_raw(metadata.uid())),
                Some(rustix::process::Gid::from_raw(metadata.gid())),
            )
            .map_err(io::Error::from)
            .context(IoSnafu)?;
            metadata.mode() & 0o7777
        }
        Record::Gateway(None) => 0o644,
        _ => 0o600,
    };
    file.set_permissions(fs::Permissions::from_mode(mode))
        .context(IoSnafu)?;
    temporary.write_all(content).context(IoSnafu)?;
    temporary.as_file().sync_all().context(IoSnafu)?;
    replace(&mut temporary, target)?;
    directory.sync_all().context(IoSnafu)
}

fn replace(temporary: &mut NamedTempFile, target: &Path) -> Result<(), Error> {
    fs::rename(temporary.path(), target).context(IoSnafu)?;
    // The old name may already have been reused, even if directory sync fails.
    temporary.disable_cleanup(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::cleanup::tests::TestError;

    #[test]
    fn publication_disarms_cleanup_before_the_old_name_can_be_reused() -> Result<(), TestError> {
        let root = tempfile::tempdir()?;
        let mut temporary = NamedTempFile::new_in(root.path())?;
        let old_name = temporary.path().to_owned();
        let target = root.path().join("record");
        temporary.write_all(b"published")?;
        boundary(replace(&mut temporary, &target))?;
        fs::write(&old_name, b"next writer")?;
        drop(temporary);
        assert_eq!(fs::read(target)?, b"published");
        assert_eq!(fs::read(old_name)?, b"next writer");
        Ok(())
    }

    #[test]
    fn private_records_use_mode_0600_and_failed_rename_cleans_up() -> Result<(), TestError> {
        for record in [
            Record::Runtime,
            Record::Marker,
            Record::Home,
            Record::Worker,
        ] {
            let root = tempfile::tempdir()?;
            let target = root.path().join("123");
            fs::create_dir(&target)?;
            assert!(write(&target, b"failed", record).is_err());
            assert_eq!(fs::read_dir(root.path())?.count(), 1);
            fs::remove_dir(&target)?;
            write(&target, b"complete", record)?;
            assert_eq!(fs::metadata(&target)?.mode() & 0o7777, 0o600);
            assert_eq!(fs::read(target)?, b"complete");
        }
        Ok(())
    }
}
