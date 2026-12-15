use std::{fs, io::ErrorKind, os::unix::fs::MetadataExt as _, path::Path};

use natsume_workstation_protocol::ControlSigningKey;
use zeroize::Zeroizing;

use crate::atomic_write::{AtomicWriteError, WritePolicy, atomic_write};

use super::ControlIdentityError;

const CONTROL_KEY_MODE: u32 = 0o600;

pub(super) fn load(path: &Path) -> Result<Option<ControlSigningKey>, ControlIdentityError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ControlIdentityError::ControlKey),
    };
    if !metadata.is_file() || metadata.mode() & 0o777 != CONTROL_KEY_MODE {
        return Err(ControlIdentityError::ControlKey);
    }

    let encoded = Zeroizing::new(fs::read(path).map_err(|_| ControlIdentityError::ControlKey)?);
    ControlSigningKey::from_pkcs8(&encoded)
        .map(Some)
        .map_err(|_| ControlIdentityError::ControlKey)
}

pub(super) fn create_or_load(path: &Path) -> Result<ControlSigningKey, ControlIdentityError> {
    let signing_key = {
        let mut seed = Zeroizing::new([0_u8; 32]);
        getrandom::fill(seed.as_mut()).map_err(|_| ControlIdentityError::ControlKeyEntropy)?;
        ControlSigningKey::from_seed(&seed).map_err(|_| ControlIdentityError::ControlKey)?
    };
    let encoded = signing_key
        .to_pkcs8()
        .map_err(|_| ControlIdentityError::ControlKeyEncoding)?;
    match atomic_write(
        path,
        encoded.as_ref(),
        CONTROL_KEY_MODE,
        WritePolicy::CreateOnly,
    ) {
        Ok(()) => Ok(signing_key),
        Err(AtomicWriteError::Conflict) => {
            load(path)?.ok_or(ControlIdentityError::ControlKeyPersistence)
        }
        Err(AtomicWriteError::Failed { .. }) => Err(ControlIdentityError::ControlKeyPersistence),
    }
}
