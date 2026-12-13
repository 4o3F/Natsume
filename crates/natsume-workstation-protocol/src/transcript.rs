use aws_lc_rs::{
    error::{KeyRejected, Unspecified},
    signature::{KeyPair as _, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair, UnparsedPublicKey},
};
use snafu::{ResultExt as _, Snafu};

use crate::{
    CONTROL_ROUTE, CONTROL_SUBPROTOCOL,
    generated::{ClientProof, ServerChallenge, client_proof},
};

/// Raw ML-DSA-65 public key size in FIPS 204.
pub const CONTROL_PUBLIC_KEY_BYTES: usize = 1952;
const CLIENT_PROOF_DOMAIN: &[u8] = b"NATSUME-DEVICE-CONTROL-CLIENT-PROOF\0";
const CLIENT_PROOF_TRANSCRIPT_VERSION: u8 = 2;

/// Failures in the control key and proof operations.
#[derive(Debug, Snafu)]
pub enum ControlProofError {
    #[snafu(display("invalid ML-DSA-65 control key"))]
    Key { source: KeyRejected },
    #[snafu(display("non-canonical ML-DSA-65 private key encoding"))]
    NonCanonicalKey,
    #[snafu(display("control key encoding failed"))]
    Encoding { source: Unspecified },
    #[snafu(display("invalid control proof fields"))]
    InvalidFields,
    #[snafu(display("control proof signing failed"))]
    Signing { source: Unspecified },
    #[snafu(display("invalid control proof signature"))]
    InvalidSignature,
}

/// ML-DSA-65 key for Device Control. The signing algorithm is fixed by the subprotocol.
pub struct ControlSigningKey(PqdsaKeyPair);

impl ControlSigningKey {
    /// Expands a private seed. Production callers must use fresh cryptographic randomness.
    ///
    /// # Errors
    /// Returns an error if key expansion fails.
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self, ControlProofError> {
        PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, seed)
            .map(Self)
            .context(KeySnafu)
    }

    /// Loads the durable control key.
    ///
    /// # Errors
    /// Requires exactly one seed-backed ML-DSA-65 PKCS#8 document.
    pub fn from_pkcs8(bytes: &[u8]) -> Result<Self, ControlProofError> {
        let key = Self(PqdsaKeyPair::from_pkcs8(&ML_DSA_65_SIGNING, bytes).context(KeySnafu)?);
        // The decoder accepts a valid prefix. Require the exact encoding the daemon writes.
        if key.to_pkcs8()?.as_ref() != bytes {
            return Err(ControlProofError::NonCanonicalKey);
        }
        Ok(key)
    }

    /// Encodes a seed-backed key as a PKCS#8 document that is wiped on drop.
    ///
    /// # Errors
    /// Returns an error if the key cannot be encoded.
    pub fn to_pkcs8(&self) -> Result<impl AsRef<[u8]> + use<>, ControlProofError> {
        self.0.to_pkcs8v1().context(EncodingSnafu)
    }

    /// Raw public key used for Enrollment and the local manifest.
    #[must_use]
    pub fn public_key(&self) -> &[u8] {
        self.0.public_key().as_ref()
    }

    /// Signs the canonical transcript with pure ML-DSA-65 and an empty context.
    ///
    /// # Errors
    /// Rejects incomplete fields, a mismatched Enrollment key or a signing failure.
    pub fn sign_client_proof(
        &self,
        challenge: &ServerChallenge,
        mut proof: ClientProof,
    ) -> Result<ClientProof, ControlProofError> {
        let message = transcript(self.public_key(), challenge, &proof)?;
        proof.signature = vec![0; ML_DSA_65_SIGNING.signature_len()];
        self.0
            .sign(&message, &mut proof.signature)
            .context(SigningSnafu)?;
        Ok(proof)
    }
}

/// Verifies a proof using the Enrollment candidate or the Server-selected Resume key.
///
/// # Errors
/// Rejects incomplete fields, a mismatched Enrollment key or an invalid signature.
pub fn verify_client_proof(
    authoritative_public_key: &[u8],
    challenge: &ServerChallenge,
    proof: &ClientProof,
) -> Result<(), ControlProofError> {
    if proof.signature.len() != ML_DSA_65_SIGNING.signature_len() {
        return Err(ControlProofError::InvalidSignature);
    }
    let message = transcript(authoritative_public_key, challenge, proof)?;
    UnparsedPublicKey::new(&ML_DSA_65, authoritative_public_key)
        .verify(&message, &proof.signature)
        .map_err(|_| ControlProofError::InvalidSignature)
}

// Only fixed-width identity fields are signed. SemVer, IP and review metadata
// are advisory. The admission boundary validates the canonical hardware UUID.
fn transcript(
    public_key: &[u8],
    challenge: &ServerChallenge,
    proof: &ClientProof,
) -> Result<Vec<u8>, ControlProofError> {
    if public_key.len() != CONTROL_PUBLIC_KEY_BYTES || challenge.challenge_nonce.len() != 32 {
        return Err(ControlProofError::InvalidFields);
    }
    let purpose = match proof.purpose.as_ref() {
        Some(client_proof::Purpose::Enrollment(attempt))
            if attempt.candidate_public_key == public_key =>
        {
            1
        }
        Some(client_proof::Purpose::Resume(_)) => 2,
        _ => return Err(ControlProofError::InvalidFields),
    };
    Ok([
        CLIENT_PROOF_DOMAIN,
        &[CLIENT_PROOF_TRANSCRIPT_VERSION],
        CONTROL_ROUTE.as_bytes(),
        &[0],
        CONTROL_SUBPROTOCOL.as_bytes(),
        &[0],
        &challenge.challenge_nonce,
        public_key,
        &[purpose],
        proof.machine_hardware_id.as_bytes(),
    ]
    .concat())
}

/// A Waiting preview is selected entirely by the current device binding on the Server.
pub struct WaitingPreview<'a> {
    pub session: &'a [u8; 16],
    pub device: &'a str,
    pub binding: &'a str,
    pub account: &'a str,
    pub digest: &'a str,
}

impl WaitingPreview<'_> {
    fn message(&self) -> Vec<u8> {
        let mut bytes = b"NATSUME-WAITING-PREVIEW-V1\0GET /api/v2/photo/waiting-preview\0".to_vec();
        bytes.extend_from_slice(self.session);
        for field in [self.device, self.binding, self.account, self.digest] {
            bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
            bytes.extend_from_slice(field.as_bytes());
        }
        bytes
    }

    #[must_use]
    pub fn signature_len() -> usize {
        ML_DSA_65_SIGNING.signature_len()
    }

    /// Signs a preview request with the enrolled device key.
    ///
    /// # Errors
    /// Returns an error if ML-DSA-65 signing fails.
    pub fn sign(&self, key: &ControlSigningKey) -> Result<Vec<u8>, ControlProofError> {
        let mut signature = vec![0; Self::signature_len()];
        key.0
            .sign(&self.message(), &mut signature)
            .context(SigningSnafu)?;
        Ok(signature)
    }

    #[must_use]
    pub fn verifies(&self, public_key: &[u8], signature: &[u8]) -> bool {
        signature.len() == Self::signature_len()
            && UnparsedPublicKey::new(&ML_DSA_65, public_key)
                .verify(&self.message(), signature)
                .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::{
        EnrollmentAttempt, EnrollmentEvidenceQuality, ResumeSession, client_proof::Purpose,
    };
    use sha2::{Digest as _, Sha256};

    #[test]
    fn preview_signature_is_scoped_to_the_current_lease_and_selected_photo()
    -> Result<(), ControlProofError> {
        let key = ControlSigningKey::from_seed(&[17; 32])?;
        let request = WaitingPreview {
            session: &[5; 16],
            device: "workstation",
            binding: "binding",
            account: "team",
            digest: "digest",
        };
        let signature = request.sign(&key)?;
        let public = key.public_key();
        assert!(request.verifies(public, &signature));
        assert!(!request.verifies(
            ControlSigningKey::from_seed(&[12; 32])?.public_key(),
            &signature
        ));
        for changed in [
            WaitingPreview {
                session: &[6; 16],
                ..request
            },
            WaitingPreview {
                device: "other",
                ..request
            },
            WaitingPreview {
                binding: "new",
                ..request
            },
            WaitingPreview {
                account: "other",
                ..request
            },
            WaitingPreview {
                digest: "replacement",
                ..request
            },
        ] {
            assert!(!changed.verifies(public, &signature));
        }
        Ok(())
    }

    fn fixture(public_key: &[u8]) -> (ServerChallenge, ClientProof) {
        let challenge = ServerChallenge {
            challenge_nonce: (0_u8..32).collect(),
        };
        let proof = ClientProof {
            client_ip: None,
            daemon_version: "2.0.0".to_owned(),
            agent_version: "2.0.0".to_owned(),
            machine_hardware_id: "a9aa9d04-3ece-5567-8260-910930ff5e03".to_owned(),
            signature: Vec::new(),
            purpose: Some(Purpose::Enrollment(EnrollmentAttempt {
                candidate_public_key: public_key.to_vec(),
                evidence_quality: EnrollmentEvidenceQuality::Strong.into(),
            })),
        };
        (challenge, proof)
    }

    #[test]
    fn transcript_has_a_stable_golden_and_ignores_non_identity_fields()
    -> Result<(), ControlProofError> {
        let public_key = [0x11; CONTROL_PUBLIC_KEY_BYTES];
        let (challenge, mut proof) = fixture(&public_key);
        let message = transcript(&public_key, &challenge, &proof)?;
        assert_eq!(
            <[u8; 32]>::from(Sha256::digest(&message)),
            [
                142, 218, 108, 22, 223, 191, 93, 251, 163, 154, 176, 194, 197, 167, 116, 239, 55,
                222, 99, 50, 5, 196, 151, 209, 69, 97, 138, 187, 69, 245, 209, 45
            ]
        );
        proof.signature = vec![0x55; 3309];
        proof.daemon_version = "2.0.1".to_owned();
        proof.agent_version = "2.0.1".to_owned();
        proof.client_ip = Some("192.0.2.1".to_owned());
        let Some(Purpose::Enrollment(attempt)) = proof.purpose.as_mut() else {
            panic!("fixture lost its Enrollment purpose");
        };
        attempt.evidence_quality = EnrollmentEvidenceQuality::Medium.into();
        assert_eq!(transcript(&public_key, &challenge, &proof)?, message);
        Ok(())
    }

    #[test]
    fn proofs_bind_challenge_key_purpose_and_machine() -> Result<(), ControlProofError> {
        let key = ControlSigningKey::from_seed(&[0x42; 32])?;
        let public = key.public_key();
        assert_eq!(public.len(), 1952);
        let (mut challenge, unsigned) = fixture(public);
        let proof = key.sign_client_proof(&challenge, unsigned)?;
        assert_eq!(proof.signature.len(), 3309);
        verify_client_proof(public, &challenge, &proof)?;
        let other = ControlSigningKey::from_seed(&[0x43; 32])?;
        assert!(verify_client_proof(other.public_key(), &challenge, &proof).is_err());
        let mut substituted = proof.clone();
        let Some(Purpose::Enrollment(attempt)) = &mut substituted.purpose else {
            panic!("fixture lost its Enrollment purpose");
        };
        attempt.candidate_public_key = other.public_key().to_vec();
        assert!(verify_client_proof(public, &challenge, &substituted).is_err());
        assert!(key.sign_client_proof(&challenge, substituted).is_err());
        let mut changed = proof.clone();
        changed.machine_hardware_id = "b9aa9d04-3ece-5567-8260-910930ff5e03".to_owned();
        assert!(verify_client_proof(public, &challenge, &changed).is_err());
        let mut resume = proof.clone();
        resume.purpose = Some(Purpose::Resume(ResumeSession {}));
        assert!(verify_client_proof(public, &challenge, &resume).is_err());
        let resume = key.sign_client_proof(&challenge, resume)?;
        verify_client_proof(public, &challenge, &resume)?;
        assert!(verify_client_proof(other.public_key(), &challenge, &resume).is_err());
        challenge.challenge_nonce[0] ^= 1;
        assert!(verify_client_proof(public, &challenge, &proof).is_err());
        assert!(verify_client_proof(public, &challenge, &resume).is_err());
        Ok(())
    }

    #[test]
    fn durable_key_requires_one_complete_ml_dsa_65_document() -> Result<(), ControlProofError> {
        let key = ControlSigningKey::from_seed(&[0x42; 32])?;
        let der = key.to_pkcs8()?;
        let encoded = der.as_ref();
        assert_eq!(
            ControlSigningKey::from_pkcs8(encoded)?.public_key(),
            key.public_key()
        );
        assert!(ControlSigningKey::from_pkcs8(&encoded[..encoded.len() - 1]).is_err());
        let mut trailing = encoded.to_vec();
        trailing.push(0);
        assert!(ControlSigningKey::from_pkcs8(&trailing).is_err());
        Ok(())
    }

    #[test]
    fn malformed_keys_signatures_and_challenges_are_rejected() -> Result<(), ControlProofError> {
        let key = ControlSigningKey::from_seed(&[0x42; 32])?;
        let public = key.public_key();
        let (mut challenge, unsigned) = fixture(public);
        let mut proof = key.sign_client_proof(&challenge, unsigned)?;
        for len in [32, 1951, 1953] {
            assert!(verify_client_proof(&vec![0; len], &challenge, &proof).is_err());
        }
        proof.signature[0] ^= 1;
        assert!(verify_client_proof(public, &challenge, &proof).is_err());
        proof.signature[0] ^= 1;
        for len in [3310, 3308, 64, 0] {
            proof.signature.resize(len, 0);
            assert!(verify_client_proof(public, &challenge, &proof).is_err());
        }
        challenge.challenge_nonce.pop();
        assert!(key.sign_client_proof(&challenge, proof).is_err());
        Ok(())
    }
}
