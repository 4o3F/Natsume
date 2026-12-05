use std::{fs, path::Path};

use natsume_workstation_ipc::{ResourceControlError, SessionRole};
use uuid::Uuid;

use super::Account;

pub(super) const BOOT_ID_PATH: &str = "proc/sys/kernel/random/boot_id";

pub(crate) fn unavailable(message: &'static str) -> ResourceControlError {
    ResourceControlError::Unavailable(message.to_owned())
}

pub(crate) fn rejected(message: &'static str) -> ResourceControlError {
    ResourceControlError::Rejected(message.to_owned())
}

pub(crate) fn read_boot_id(filesystem_root: &Path) -> Result<String, ResourceControlError> {
    let value = fs::read_to_string(filesystem_root.join(BOOT_ID_PATH))
        .map_err(|_| unavailable("boot identity is unavailable"))?;
    let value = value.trim();
    if !valid_boot_id(value) {
        return Err(rejected("boot identity is invalid"));
    }
    Ok(value.to_owned())
}

pub(crate) fn valid_boot_id(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|parsed| parsed.hyphenated().to_string() == value)
}

pub(crate) const fn role_name(role: SessionRole) -> &'static str {
    match role {
        SessionRole::Waiting => "waiting",
        SessionRole::Contest => "contest",
    }
}

/// Unix account names are independent of the fixed role/CLI tokens.
pub(crate) const fn account_name(role: SessionRole) -> &'static str {
    match role {
        SessionRole::Waiting => "waiting",
        SessionRole::Contest => "teams",
    }
}

pub(crate) fn account(root: &Path, name: &str) -> Result<Account, ResourceControlError> {
    let passwd = fs::read_to_string(root.join("etc/passwd"))
        .map_err(|_| unavailable("fixed graphical accounts are unavailable"))?;
    let rows: Vec<Vec<&str>> = passwd
        .lines()
        .map(|line| line.split(':').collect())
        .collect();
    let matching: Vec<_> = rows
        .iter()
        .filter(|row| row.first() == Some(&name))
        .collect();
    let [row] = matching.as_slice() else {
        return Err(rejected("fixed graphical account is missing or ambiguous"));
    };
    if row.len() != 7 {
        return Err(rejected("fixed graphical account is invalid"));
    }
    let uid = row.get(2).and_then(|value| value.parse::<u32>().ok());
    let gid = row.get(3).and_then(|value| value.parse::<u32>().ok());
    let (Some(uid), Some(gid)) = (uid, gid) else {
        return Err(rejected("fixed graphical account is invalid"));
    };
    if uid == 0
        || rows
            .iter()
            .filter(|row| row.get(2).and_then(|value| value.parse::<u32>().ok()) == Some(uid))
            .count()
            != 1
    {
        return Err(rejected("fixed graphical UID is not unique"));
    }
    Ok(Account { uid, gid })
}
