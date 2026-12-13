use std::{
    fs,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    path::Path,
};

use natsume_workstation_protocol::{
    ControlSigningKey,
    generated::{EnrollmentAuthority, EnrollmentEvidenceQuality, ServerChallenge, client_proof},
    verify_client_proof,
};
use sha2::{Digest as _, Sha256};
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

use super::super::{
    CONTROL_KEY_NAME, CONTROL_MANIFEST_NAME, ControlIdentityError, load_or_create_identity,
};

const MACHINE_ID: Uuid = Uuid::from_u128(0xa9aa_9d04_3ece_5567_8260_9109_30ff_5e03);
const DEVICE_ID: &str = "01900000-0000-7000-8000-000000000001";
// RFC 8410 Ed25519 fixture, deliberately rejected by the control key loader.
const ED25519_TEST_KEY_DER: [u8; 83] = [
    0x30, 0x51, 0x02, 0x01, 0x01, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
    0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
    0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
    0x81, 0x21, 0x00, 0xd0, 0x4a, 0xb2, 0x32, 0x74, 0x2b, 0xb4, 0xab, 0x3a, 0x13, 0x68, 0xbd, 0x46,
    0x15, 0xe4, 0xe6, 0xd0, 0x22, 0x4a, 0xb7, 0x1a, 0x01, 0x6b, 0xaf, 0x85, 0x20, 0xa3, 0x32, 0xc9,
    0x77, 0x87, 0x37,
];
fn fixture_key() -> ControlSigningKey {
    ControlSigningKey::from_seed(&[0x11; 32]).unwrap_or_else(|error| panic!("test key: {error}"))
}

fn require_tempdir() -> TempDir {
    match tempdir() {
        Ok(directory) => directory,
        Err(error) => panic!("test directory must be created: {error}"),
    }
}

fn write_owner_only(path: &Path, bytes: &[u8]) {
    if let Err(error) = fs::write(path, bytes) {
        panic!("control artifact fixture must be written: {error}");
    }
    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
        panic!("control artifact fixture mode must be set: {error}");
    }
}

fn require_read(path: &Path) -> Vec<u8> {
    match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => panic!("control artifact must be readable: {error}"),
    }
}

fn require_mode(path: &Path) -> u32 {
    match fs::symlink_metadata(path) {
        Ok(metadata) => metadata.mode() & 0o777,
        Err(error) => panic!("control artifact metadata must be readable: {error}"),
    }
}

fn raw_manifest(machine_hardware_id: &str, control_public_key: &str, extra_field: &str) -> String {
    format!(
        r#"{{"format_version":2,"machine_hardware_id":"{machine_hardware_id}","control_public_key":"{control_public_key}"{extra_field}}}"#
    )
}

#[test]
fn new_identity_is_owner_only_stable_and_has_no_credential_directory() {
    let directory = require_tempdir();
    if let Err(error) = load_or_create_identity(directory.path(), MACHINE_ID) {
        panic!("dormant control identity must be created: {error}");
    }
    let key_path = directory.path().join(CONTROL_KEY_NAME);
    let manifest_path = directory.path().join(CONTROL_MANIFEST_NAME);
    let first_key = require_read(&key_path);
    let first_manifest = require_read(&manifest_path);

    assert!(ControlSigningKey::from_pkcs8(&first_key).is_ok());
    assert_eq!(require_mode(&key_path), 0o600);
    assert_eq!(require_mode(&manifest_path), 0o600);
    assert!(!directory.path().join("credentials").exists());

    if let Err(error) = load_or_create_identity(directory.path(), MACHINE_ID) {
        panic!("dormant control identity must reload: {error}");
    }
    assert_eq!(require_read(&key_path), first_key);
    assert_eq!(require_read(&manifest_path), first_manifest);
}

#[test]
fn separate_first_starts_generate_distinct_control_keys() {
    let first = require_tempdir();
    let second = require_tempdir();
    for directory in [&first, &second] {
        if let Err(error) = load_or_create_identity(directory.path(), MACHINE_ID) {
            panic!("dormant control identity must be created: {error}");
        }
    }

    let first_key = require_read(&first.path().join(CONTROL_KEY_NAME));
    let second_key = require_read(&second.path().join(CONTROL_KEY_NAME));
    assert_ne!(first_key, second_key);
}

#[test]
fn key_only_crash_state_converges_to_the_public_key_golden() {
    let directory = require_tempdir();
    let key_path = directory.path().join(CONTROL_KEY_NAME);
    let key = fixture_key();
    let encoded = key
        .to_pkcs8()
        .unwrap_or_else(|error| panic!("test key encoding: {error}"));
    write_owner_only(&key_path, encoded.as_ref());

    if let Err(error) = load_or_create_identity(directory.path(), MACHINE_ID) {
        panic!("key-only state must converge: {error}");
    }

    assert_eq!(require_read(&key_path), encoded.as_ref());
    // Independently derived with OpenSSL from the same seed.
    assert_eq!(
        hex::encode(Sha256::digest(key.public_key())),
        "0575d15a041b8b573635522018f2d25d0cc1c1d6d5295da66c52e12bc29402fc"
    );
    let expected = raw_manifest(&MACHINE_ID.to_string(), &hex::encode(key.public_key()), "");
    let manifest_path = directory.path().join(CONTROL_MANIFEST_NAME);
    assert_eq!(require_read(&manifest_path), expected.as_bytes());
}

#[test]
fn invalid_keys_are_never_replaced_or_completed_with_a_manifest() {
    let encoded = fixture_key()
        .to_pkcs8()
        .unwrap_or_else(|error| panic!("test key encoding: {error}"));
    let mut trailing = encoded.as_ref().to_vec();
    trailing.push(0);

    for invalid in [
        b"not a PKCS#8 key".as_slice(),
        &ED25519_TEST_KEY_DER,
        &trailing,
    ] {
        let directory = require_tempdir();
        let key_path = directory.path().join(CONTROL_KEY_NAME);
        write_owner_only(&key_path, invalid);
        assert!(matches!(
            load_or_create_identity(directory.path(), MACHINE_ID),
            Err(ControlIdentityError::ControlKey)
        ));
        assert_eq!(require_read(&key_path), invalid);
        assert!(!directory.path().join(CONTROL_MANIFEST_NAME).exists());
    }
}

#[test]
fn manifest_without_key_fails_closed_without_creating_a_key() {
    let expected = raw_manifest(
        &MACHINE_ID.to_string(),
        &hex::encode(fixture_key().public_key()),
        "",
    );
    let directory = require_tempdir();
    let manifest_path = directory.path().join(CONTROL_MANIFEST_NAME);
    write_owner_only(&manifest_path, expected.as_bytes());

    let result = load_or_create_identity(directory.path(), MACHINE_ID);

    assert!(matches!(result, Err(ControlIdentityError::ControlKey)));
    assert!(!directory.path().join(CONTROL_KEY_NAME).exists());
    assert_eq!(require_read(&manifest_path), expected.as_bytes());
}

#[test]
fn mismatched_noncanonical_and_unknown_manifest_values_make_zero_writes() {
    let key = fixture_key();
    let encoded = key
        .to_pkcs8()
        .unwrap_or_else(|error| panic!("test key encoding: {error}"));
    let public = hex::encode(key.public_key());
    let invalid_manifests = [
        raw_manifest("550e8400-e29b-51d4-a716-446655440000", &public, ""),
        raw_manifest("A9AA9D04-3ECE-5567-8260-910930FF5E03", &public, ""),
        raw_manifest(
            &MACHINE_ID.to_string(),
            &"00".repeat(key.public_key().len()),
            "",
        ),
        raw_manifest(&MACHINE_ID.to_string(), &public.to_ascii_uppercase(), ""),
        raw_manifest(&MACHINE_ID.to_string(), &public, r#", "unknown":true"#),
        raw_manifest(
            &MACHINE_ID.to_string(),
            &public,
            r#", "device_id":"550e8400-e29b-41d4-a716-446655440000""#,
        ),
        raw_manifest(&MACHINE_ID.to_string(), &public, "").replacen(
            "\"format_version\":2",
            "\"format_version\":1",
            1,
        ),
    ];

    for invalid in invalid_manifests {
        let directory = require_tempdir();
        let key_path = directory.path().join(CONTROL_KEY_NAME);
        let manifest_path = directory.path().join(CONTROL_MANIFEST_NAME);
        write_owner_only(&key_path, encoded.as_ref());
        write_owner_only(&manifest_path, invalid.as_bytes());

        let result = load_or_create_identity(directory.path(), MACHINE_ID);

        assert!(matches!(result, Err(ControlIdentityError::Manifest)));
        assert_eq!(require_read(&key_path), encoded.as_ref());
        assert_eq!(require_read(&manifest_path), invalid.as_bytes());
        let entry_count = match fs::read_dir(directory.path()) {
            Ok(entries) => entries.count(),
            Err(error) => panic!("control directory must be readable: {error}"),
        };
        assert_eq!(entry_count, 2, "manifest rejection created an artifact");
    }
}

#[test]
fn enrollment_authority_is_durable_before_resume_becomes_possible() {
    let directory = require_tempdir();
    let mut identity = load_or_create_identity(directory.path(), MACHINE_ID)
        .unwrap_or_else(|error| panic!("control identity must be created: {error}"));
    assert!(identity.is_enrolling());

    let authority = EnrollmentAuthority {
        device_id: DEVICE_ID.to_owned(),
    };
    identity
        .install_authority(&authority)
        .unwrap_or_else(|error| panic!("authority must be installed: {error}"));
    assert!(!identity.is_enrolling());

    let manifest_path = directory.path().join(CONTROL_MANIFEST_NAME);
    assert_eq!(
        require_read(&manifest_path),
        format!(
            r#"{{"format_version":2,"machine_hardware_id":"{MACHINE_ID}","control_public_key":"{}","device_id":"{DEVICE_ID}"}}"#,
            hex::encode(identity.key.public_key())
        )
        .as_bytes()
    );

    let reloaded = load_or_create_identity(directory.path(), MACHINE_ID)
        .unwrap_or_else(|error| panic!("active identity must reload: {error}"));
    assert!(!reloaded.is_enrolling());
}

#[test]
fn failed_activation_keeps_the_in_memory_manifest_dormant() {
    let directory = require_tempdir();
    if let Err(error) = load_or_create_identity(directory.path(), MACHINE_ID) {
        panic!("control identity must be created: {error}");
    }
    let manifest_path = directory.path().join(CONTROL_MANIFEST_NAME);
    let Some(mut manifest) = super::load(&manifest_path)
        .unwrap_or_else(|error| panic!("control manifest must load: {error}"))
    else {
        panic!("control manifest must exist");
    };
    let device_id = crate::canonical_uuid_v7(DEVICE_ID)
        .unwrap_or_else(|| panic!("Device ID fixture must be valid"));

    let result = manifest.activate(
        &directory.path().join("missing").join(CONTROL_MANIFEST_NAME),
        device_id,
    );

    assert!(matches!(
        result,
        Err(ControlIdentityError::ManifestPersistence)
    ));
    assert_eq!(manifest.device_id(), None);
}

#[test]
fn different_or_invalid_enrollment_authority_cannot_replace_active_manifest() {
    let directory = require_tempdir();
    let mut identity = load_or_create_identity(directory.path(), MACHINE_ID)
        .unwrap_or_else(|error| panic!("control identity must be created: {error}"));
    let authority = EnrollmentAuthority {
        device_id: DEVICE_ID.to_owned(),
    };
    identity
        .install_authority(&authority)
        .unwrap_or_else(|error| panic!("authority must be installed: {error}"));
    let manifest_path = directory.path().join(CONTROL_MANIFEST_NAME);
    let installed = require_read(&manifest_path);

    for rejected in [
        "01900000-0000-7000-8000-000000000002",
        "01900000-0000-4000-8000-000000000001",
        "01900000-0000-7000-8000-000000000001 ",
    ] {
        let result = identity.install_authority(&EnrollmentAuthority {
            device_id: rejected.to_owned(),
        });
        assert!(matches!(result, Err(ControlIdentityError::Manifest)));
        assert_eq!(require_read(&manifest_path), installed);
    }
}

#[test]
fn durable_manifest_selects_enrollment_then_resume_with_the_same_key()
-> Result<(), natsume_workstation_protocol::ControlProofError> {
    let directory = require_tempdir();
    let mut identity = load_or_create_identity(directory.path(), MACHINE_ID)
        .unwrap_or_else(|error| panic!("control identity must be created: {error}"));
    let challenge = ServerChallenge {
        challenge_nonce: (0_u8..32).collect(),
    };

    let enrollment = identity.proof(&challenge, MACHINE_ID, EnrollmentEvidenceQuality::Strong)?;
    assert!(matches!(
        enrollment.purpose.as_ref(),
        Some(client_proof::Purpose::Enrollment(_))
    ));
    verify_client_proof(identity.key.public_key(), &challenge, &enrollment)?;

    identity
        .install_authority(&EnrollmentAuthority {
            device_id: DEVICE_ID.to_owned(),
        })
        .unwrap_or_else(|error| panic!("authority must be installed: {error}"));
    let resume = identity.proof(&challenge, MACHINE_ID, EnrollmentEvidenceQuality::Strong)?;
    assert!(matches!(
        resume.purpose.as_ref(),
        Some(client_proof::Purpose::Resume(_))
    ));
    verify_client_proof(identity.key.public_key(), &challenge, &resume)?;
    Ok(())
}
