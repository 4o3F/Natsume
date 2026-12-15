use std::{
    env,
    fs::{self, File},
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

use natsume_workstation_ipc::{ResourceControlError, SessionRole};
use procfs::process::Process;
use rustix::fs::{Mode, OFlags};

use crate::{
    atomic_write::{self, Record},
    home,
    processes::{Identity, start_time},
    session::{account_name, read_boot_id, rejected, unavailable, valid_boot_id},
};

const RUNTIME: &str = "run/natsume-privileged";
const PERMIT: &str = "contest-permit";
const WORKERS: &str = "contest-workers";
const WORKER_EXE: &str = "/usr/libexec/gdm-session-worker";

/// Shared by the service and fixed root login entry; never held by `pam_exec`.
pub(crate) struct MutationGuard {
    _lock: File,
}

/// Kept across Home mutation after permission withdrawal and worker drainage.
pub(crate) struct MaintenanceGuard {
    _lock: File,
}

#[derive(Debug, PartialEq, Eq)]
struct Worker {
    boot: String,
    pid: i32,
    start: u64,
}

fn runtime(root: &Path) -> PathBuf {
    root.join(RUNTIME)
}

fn checked_directory(path: &Path) -> Result<(), ResourceControlError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| unavailable("login admission directory is unavailable"))?;
    if !metadata.is_dir()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(rejected("login admission directory is unsafe"));
    }
    Ok(())
}

fn lock_file(root: &Path, name: &str) -> Result<File, ResourceControlError> {
    checked_directory(&runtime(root))?;
    let file = File::from(
        rustix::fs::open(
            runtime(root).join(name),
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|_| unavailable("login admission lock is unavailable"))?,
    );
    let metadata = file
        .metadata()
        .map_err(|_| unavailable("login admission lock is unavailable"))?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(rejected("login admission lock is unsafe"));
    }
    Ok(file)
}

pub(crate) fn mutation(root: &Path) -> Result<MutationGuard, ResourceControlError> {
    let lock = lock_file(root, "session-mutation.lock")?;
    lock.try_lock()
        .map_err(|_| unavailable("another graphical mutation is in progress"))?;
    Ok(MutationGuard { _lock: lock })
}

pub(crate) fn close(root: &Path) -> Result<(), ResourceControlError> {
    checked_directory(&runtime(root))?;
    match fs::remove_file(runtime(root).join(PERMIT)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(unavailable("contest login permission cannot be withdrawn")),
    }
}

pub(crate) fn open(root: &Path) -> Result<(), ResourceControlError> {
    home::cleanup::require_policy(root)?;
    let lock = lock_file(root, "contest-admission.lock")?;
    lock.try_lock()
        .map_err(|_| unavailable("contest admission is busy"))?;
    home::window::require_closed(root)?;
    atomic_write::write(
        &runtime(root).join(PERMIT),
        read_boot_id(root)?.as_bytes(),
        Record::Marker,
    )
}

pub(crate) fn require_open(root: &Path) -> Result<(), ResourceControlError> {
    home::cleanup::require_policy(root)?;
    let permit = fs::read_to_string(runtime(root).join(PERMIT))
        .map_err(|_| rejected("contest login permission is closed"))?;
    home::window::require_closed(root)?;
    if permit != read_boot_id(root)? {
        return Err(rejected("contest login permission is stale"));
    }
    Ok(())
}

impl Worker {
    fn parse(value: &str) -> Option<Self> {
        let mut lines = value.lines();
        let boot = lines.next()?.to_owned();
        let pid = lines.next()?.parse::<i32>().ok()?;
        let start = lines.next()?.parse::<u64>().ok()?;
        (valid_boot_id(&boot) && pid > 1 && start > 0 && lines.next().is_none()).then_some(Self {
            boot,
            pid,
            start,
        })
    }

    fn encode(&self) -> String {
        format!("{}\n{}\n{}\n", self.boot, self.pid, self.start)
    }
}

fn live_workers(root: &Path) -> Result<Vec<Identity>, ResourceControlError> {
    let mut live = Vec::new();
    let directory = runtime(root).join(WORKERS);
    checked_directory(&directory)?;
    let boot = read_boot_id(root)?;
    for entry in fs::read_dir(&directory)
        .map_err(|_| unavailable("PAM worker registrations are unavailable"))?
    {
        let entry = entry.map_err(|_| unavailable("PAM worker registration is unavailable"))?;
        let name = entry.file_name();
        if let Some(pid) = name.to_str().and_then(|name| name.strip_suffix(".pending"))
            && pid
                .parse::<i32>()
                .is_ok_and(|number| number > 1 && number.to_string() == pid)
        {
            atomic_write::discard_worker(&entry.path())?;
            continue;
        }
        let metadata = entry
            .file_type()
            .map_err(|_| unavailable("PAM worker registration is unavailable"))?;
        if !metadata.is_file() {
            return Err(rejected("PAM worker registration is invalid"));
        }
        let worker = fs::read_to_string(entry.path())
            .ok()
            .and_then(|value| Worker::parse(&value))
            .filter(|worker| name == worker.pid.to_string().as_str())
            .ok_or_else(|| rejected("PAM worker registration is invalid"))?;
        if worker.boot == boot && start_time(root, worker.pid)? == Some(worker.start) {
            live.push(Identity {
                pid: worker.pid,
                start: worker.start,
            });
            continue;
        }
        fs::remove_file(entry.path())
            .map_err(|_| unavailable("stale PAM worker registration cannot be removed"))?;
    }
    Ok(live)
}

fn no_live_workers(root: &Path) -> Result<(), ResourceControlError> {
    if live_workers(root)?.is_empty() {
        Ok(())
    } else {
        Err(unavailable("a registered PAM worker is still running"))
    }
}

pub(crate) fn stop_workers(
    root: &Path,
    signal: rustix::process::Signal,
) -> Result<(), ResourceControlError> {
    let lock = lock_file(root, "contest-admission.lock")?;
    lock.try_lock()
        .map_err(|_| unavailable("a PAM admission check is in progress"))?;
    if runtime(root)
        .join(PERMIT)
        .try_exists()
        .map_err(|_| unavailable("contest permission cannot be inspected"))?
    {
        return Err(rejected("contest admission must be closed before drainage"));
    }
    let workers = live_workers(root)?;
    drop(lock);
    for identity in workers {
        crate::processes::signal(identity, signal)?;
    }
    Ok(())
}

pub(crate) fn maintenance(root: &Path) -> Result<MaintenanceGuard, ResourceControlError> {
    let lock = lock_file(root, "contest-admission.lock")?;
    lock.try_lock()
        .map_err(|_| unavailable("a PAM admission check is in progress"))?;
    if runtime(root)
        .join(PERMIT)
        .try_exists()
        .map_err(|_| unavailable("contest permission cannot be inspected"))?
    {
        return Err(rejected(
            "contest admission must be closed before maintenance",
        ));
    }
    no_live_workers(root)?;
    Ok(MaintenanceGuard { _lock: lock })
}

/// A timed-out API client may leave a worker before logind knows the session.
/// Resampling only logind must not authorize a second contest login transaction.
pub(crate) fn require_no_workers(root: &Path) -> Result<(), ResourceControlError> {
    let lock = lock_file(root, "contest-admission.lock")?;
    lock.try_lock()
        .map_err(|_| unavailable("a PAM admission check is in progress"))?;
    no_live_workers(root)
}

/// Called only by stock `pam_exec`; PAM supplies policy input, never a worker PID.
///
/// # Errors
/// Rejects invalid callers, closed admission and unavailable worker evidence.
pub fn pam_gate() -> Result<(), ResourceControlError> {
    let user = env::var("PAM_USER").map_err(|_| rejected("PAM user is unavailable"))?;
    let phase = env::var("PAM_TYPE").map_err(|_| rejected("PAM phase is unavailable"))?;
    if user != account_name(SessionRole::Contest) || phase == "close_session" {
        return Ok(());
    }
    if !matches!(phase.as_str(), "auth" | "account" | "open_session")
        || !rustix::process::getuid().is_root()
        || !rustix::process::geteuid().is_root()
    {
        return Err(rejected("PAM gate invocation is invalid"));
    }
    let parent = rustix::process::getppid().ok_or_else(|| rejected("PAM worker is absent"))?;
    let process = Process::new(parent.as_raw_nonzero().get())
        .map_err(|_| rejected("PAM worker is unavailable"))?;
    let status = process
        .status()
        .map_err(|_| rejected("PAM worker is unavailable"))?;
    if status.ruid != 0
        || status.euid != 0
        || process
            .exe()
            .map_err(|_| rejected("PAM worker is unavailable"))?
            != Path::new(WORKER_EXE)
    {
        return Err(rejected("PAM caller is not the fixed GDM worker"));
    }
    let root = Path::new("/");
    let lock = lock_file(root, "contest-admission.lock")?;
    lock.try_lock_shared()
        .map_err(|_| rejected("contest admission is closed for maintenance"))?;
    require_open(root)?;
    home::require_template(root)?;
    checked_directory(&runtime(root).join(WORKERS))?;
    let worker = Worker {
        boot: read_boot_id(root)?,
        pid: process.pid,
        start: process
            .stat()
            .map_err(|_| rejected("PAM worker is unavailable"))?
            .starttime,
    };
    if rustix::process::getppid() != Some(parent) {
        return Err(rejected("PAM worker changed during admission"));
    }
    atomic_write::write(
        &runtime(root).join(WORKERS).join(worker.pid.to_string()),
        worker.encode().as_bytes(),
        Record::Worker,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::cleanup::tests::TestError;
    use std::os::unix::fs::PermissionsExt as _;

    const BOOT: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn fixture() -> Result<tempfile::TempDir, TestError> {
        let root = tempfile::tempdir()?;
        home::cleanup::tests::policy_fixture(root.path())?;
        for path in [runtime(root.path()), runtime(root.path()).join(WORKERS)] {
            fs::create_dir_all(&path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        fs::create_dir_all(root.path().join("proc/sys/kernel/random"))?;
        fs::write(root.path().join("proc/sys/kernel/random/boot_id"), BOOT)?;
        Ok(root)
    }

    #[test]
    fn permits_are_boot_bound_and_exclusive_maintenance_blocks_admission()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = fixture()?;
        open(root.path())?;
        require_open(root.path())?;
        assert!(maintenance(root.path()).is_err());
        fs::write(
            root.path().join("proc/sys/kernel/random/boot_id"),
            "550e8400-e29b-41d4-a716-446655440001",
        )?;
        assert!(require_open(root.path()).is_err());
        close(root.path())?;
        let guard = maintenance(root.path())?;
        assert!(open(root.path()).is_err());
        drop(guard);
        open(root.path())?;
        Ok(())
    }

    #[test]
    fn free_flock_does_not_prove_worker_exit_and_pid_reuse_is_distinguished()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = fixture()?;
        let process = Process::myself()?;
        let mut worker = Worker {
            boot: BOOT.to_owned(),
            pid: process.pid,
            start: process.stat()?.starttime,
        };
        let proc_dir = root.path().join("proc").join(worker.pid.to_string());
        fs::create_dir(&proc_dir)?;
        fs::copy("/proc/self/stat", proc_dir.join("stat"))?;
        let record = runtime(root.path())
            .join(WORKERS)
            .join(worker.pid.to_string());
        fs::write(&record, worker.encode())?;
        assert!(maintenance(root.path()).is_err());
        assert!(require_no_workers(root.path()).is_err());
        worker.start += 1;
        fs::write(&record, worker.encode())?;
        drop(maintenance(root.path())?);
        assert!(!record.exists());
        fs::write(&record, "corrupt")?;
        assert!(maintenance(root.path()).is_err());
        assert!(record.exists());
        Ok(())
    }

    #[test]
    fn interrupted_worker_publication_is_recovered_only_under_exclusive_lock()
    -> Result<(), TestError> {
        let root = fixture()?;
        let target = runtime(root.path()).join(WORKERS).join("123");
        let pending = target.with_extension("pending");
        let publisher = lock_file(root.path(), "contest-admission.lock")?;
        publisher.try_lock_shared().map_err(std::io::Error::from)?;
        fs::write(&pending, "partial")?;
        fs::set_permissions(&pending, fs::Permissions::from_mode(0o600))?;
        assert!(atomic_write::write(&target, b"other", Record::Worker).is_err());
        assert_eq!(fs::read(&pending)?, b"partial");
        assert!(maintenance(root.path()).is_err());
        assert!(pending.exists());
        drop(publisher);

        let result = maintenance(root.path()).map(drop);
        assert!(
            result.is_ok(),
            "abandoned worker record blocked maintenance: {result:?}"
        );
        assert!(!pending.exists());
        Ok(())
    }

    #[test]
    fn maintenance_preserves_invalid_or_linked_worker_temporaries() -> Result<(), TestError> {
        let root = fixture()?;
        let workers = runtime(root.path()).join(WORKERS);
        for name in [
            "1.pending",
            "012.pending",
            "bad.pending",
            "12.pending.extra",
            "12",
        ] {
            let path = workers.join(name);
            fs::write(&path, "partial")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            assert!(maintenance(root.path()).is_err(), "accepted {name}");
            assert_eq!(fs::read(&path)?, b"partial");
            fs::remove_file(path)?;
        }
        let outside = root.path().join("keep");
        fs::write(&outside, b"keep")?;
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o600))?;
        let pending = workers.join("12.pending");
        fs::write(&pending, b"not private")?;
        fs::set_permissions(&pending, fs::Permissions::from_mode(0o644))?;
        assert!(maintenance(root.path()).is_err());
        assert_eq!(fs::read(&pending)?, b"not private");
        fs::remove_file(&pending)?;
        fs::hard_link(&outside, &pending)?;
        assert!(maintenance(root.path()).is_err());
        assert!(pending.exists());
        fs::remove_file(&pending)?;
        std::os::unix::fs::symlink(&outside, &pending)?;
        assert!(maintenance(root.path()).is_err());
        assert!(pending.is_symlink());
        assert_eq!(fs::read(outside)?, b"keep");
        Ok(())
    }

    #[test]
    fn interrupted_permission_publication_can_be_retried_after_home_verification()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = fixture()?;
        fs::write(
            runtime(root.path()).join("contest-permit.pending"),
            "partial",
        )?;
        assert!(require_open(root.path()).is_err());
        open(root.path())?;
        require_open(root.path())?;
        Ok(())
    }

    #[test]
    fn root_mutations_share_a_cross_process_lock() -> Result<(), Box<dyn std::error::Error>> {
        let root = fixture()?;
        let guard = mutation(root.path())?;
        assert!(mutation(root.path()).is_err());
        drop(guard);
        drop(mutation(root.path())?);
        Ok(())
    }
}
