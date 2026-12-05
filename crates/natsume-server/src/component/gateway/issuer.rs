use std::{fs, path::Path};

#[cfg(test)]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use rcgen::{
    CertificateParams, DistinguishedName, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, PublicKeyData, SanType, SerialNumber,
    SignatureAlgorithm,
};
use rustls_pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject};
use snafu::Snafu;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use x509_parser::{
    certification_request::X509CertificationRequest,
    oid_registry::{OID_EC_P256, OID_KEY_TYPE_EC_PUBLIC_KEY, OID_SIG_ECDSA_WITH_SHA256},
    parse_x509_certificate,
    prelude::{FromDer, X509Version},
};
use zeroize::Zeroize;

use crate::{config::GatewaySiteConfig, tls::read_private_file};

const CLOCK_SKEW_ALLOWANCE: Duration = Duration::minutes(5);

/// Concrete Origin CA signer for the fixed Gateway leaf profile.
pub(in crate::component::gateway) struct GatewayIssuer {
    issuer: Issuer<'static, KeyPair>,
    gateway_hostname: String,
    gateway_not_after: OffsetDateTime,
    #[cfg(test)]
    issue_count: Arc<AtomicUsize>,
}

impl GatewayIssuer {
    /// Loads and validates the fixed Origin CA material.
    pub(in crate::component::gateway) fn load(
        ca_certificate_path: &Path,
        ca_private_key_path: &Path,
        packaged_trust_root_path: &Path,
        site: &GatewaySiteConfig,
    ) -> Result<Self, GatewayIssuerError> {
        let ca_certificate_der = CertificateDer::from(
            read_private_file(ca_certificate_path)
                .map_err(|source| GatewayIssuerError::IdentityFile { source })?,
        );
        let packaged_trust_root_der = parse_packaged_trust_root(
            fs::read(packaged_trust_root_path)
                .map_err(|source| GatewayIssuerError::TrustRootFile { source })?,
        )?;
        let mut ca_private_key = read_private_file(ca_private_key_path)
            .map_err(|source| GatewayIssuerError::IdentityFile { source })?;
        let result = Self::new(
            &ca_certificate_der,
            &PrivatePkcs8KeyDer::from(ca_private_key.as_slice()),
            &packaged_trust_root_der,
            site,
        );
        ca_private_key.zeroize();
        result
    }

    pub(super) fn new(
        ca_certificate_der: &CertificateDer<'_>,
        ca_private_key_der: &PrivatePkcs8KeyDer<'_>,
        packaged_trust_root_der: &CertificateDer<'_>,
        site: &GatewaySiteConfig,
    ) -> Result<Self, GatewayIssuerError> {
        if ca_certificate_der.as_ref() != packaged_trust_root_der.as_ref() {
            return Err(GatewayIssuerError::TrustRootMismatch);
        }

        let (remainder, ca_certificate) = parse_x509_certificate(ca_certificate_der.as_ref())
            .map_err(|source| GatewayIssuerError::Certificate { source })?;
        if !remainder.is_empty()
            || !ca_certificate
                .basic_constraints()
                .map_err(|source| GatewayIssuerError::CertificateExtension { source })?
                .is_some_and(|constraints| constraints.value.ca)
            || ca_certificate
                .key_usage()
                .map_err(|source| GatewayIssuerError::CertificateExtension { source })?
                .is_some_and(|usage| !usage.value.key_cert_sign())
        {
            return Err(GatewayIssuerError::InvalidOriginCa);
        }

        let key_pair = KeyPair::try_from(ca_private_key_der)
            .map_err(|source| GatewayIssuerError::OriginCa { source })?;
        if key_pair.public_key_raw()
            != ca_certificate
                .tbs_certificate
                .subject_pki
                .subject_public_key
                .data
                .as_ref()
        {
            return Err(GatewayIssuerError::InvalidOriginCa);
        }

        let issuer = Issuer::from_ca_cert_der(ca_certificate_der, key_pair)
            .map_err(|source| GatewayIssuerError::OriginCa { source })?;
        Ok(Self {
            issuer,
            gateway_hostname: site.gateway_hostname().to_owned(),
            gateway_not_after: site.gateway_not_after().timestamp(),
            #[cfg(test)]
            issue_count: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Verifies the exact PKCS#10 DER before it becomes an accepted durable fact.
    pub(in crate::component::gateway) fn validate_csr(
        csr_der: &[u8],
    ) -> Result<(), GatewayIssuerError> {
        parse_csr_public_key(csr_der).map(|_| ())
    }

    /// Signs the exact accepted CSR public key using the fixed Gateway leaf profile.
    pub(in crate::component::gateway) fn issue(
        &self,
        credential_id: Uuid,
        csr_der: &[u8],
    ) -> Result<IssuedGatewayCertificate, GatewayIssuerError> {
        let public_key = parse_csr_public_key(csr_der)?;
        let not_before = OffsetDateTime::now_utc()
            .checked_sub(CLOCK_SKEW_ALLOWANCE)
            .ok_or(GatewayIssuerError::InvalidValidity)?;
        if self.gateway_not_after <= not_before {
            return Err(GatewayIssuerError::InvalidValidity);
        }

        let mut params = CertificateParams::default();
        params.not_before = not_before;
        params.not_after = self.gateway_not_after;
        params.serial_number = Some(SerialNumber::from(credential_id.as_bytes().to_vec()));
        params.subject_alt_names = vec![SanType::DnsName(
            self.gateway_hostname
                .as_str()
                .try_into()
                .map_err(|source| GatewayIssuerError::IssuanceFailed { source })?,
        )];
        params.distinguished_name = DistinguishedName::new();
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

        #[cfg(test)]
        self.issue_count.fetch_add(1, Ordering::Relaxed);
        let leaf = params
            .signed_by(&public_key, &self.issuer)
            .map_err(|source| GatewayIssuerError::IssuanceFailed { source })?;
        Ok(IssuedGatewayCertificate {
            leaf_der: leaf.der().as_ref().to_vec(),
        })
    }
}

#[cfg(test)]
impl GatewayIssuer {
    pub(in crate::component::gateway) fn for_test()
    -> Result<(Self, Arc<AtomicUsize>), GatewayIssuerError> {
        use rcgen::BasicConstraints;

        let site = GatewaySiteConfig::for_test(
            "gateway.contest.example",
            "2099-01-02T00:00:00Z",
            "2099-01-01T00:00:00Z",
        )
        .map_err(|source| GatewayIssuerError::TestConfig { source })?;
        let mut ca_params = CertificateParams::default();
        ca_params.distinguished_name = DistinguishedName::new();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let ca_key =
            KeyPair::generate().map_err(|source| GatewayIssuerError::IssuanceFailed { source })?;
        let ca_certificate = ca_params
            .self_signed(&ca_key)
            .map_err(|source| GatewayIssuerError::IssuanceFailed { source })?;
        let mut ca_private_key = ca_key.serialize_der();
        let ca_certificate_der = ca_certificate.der().clone();
        let result = Self::new(
            &ca_certificate_der,
            &PrivatePkcs8KeyDer::from(ca_private_key.as_slice()),
            &ca_certificate_der,
            &site,
        );
        ca_private_key.zeroize();
        result.map(|issuer| {
            let issue_count = Arc::clone(&issuer.issue_count);
            (issuer, issue_count)
        })
    }
}

/// Exact durable certificate bytes produced by one successful issuance.
pub(in crate::component::gateway) struct IssuedGatewayCertificate {
    leaf_der: Vec<u8>,
}

impl IssuedGatewayCertificate {
    pub(in crate::component::gateway) fn into_leaf_der(self) -> Vec<u8> {
        self.leaf_der
    }
}

/// Redacted Gateway issuer failure.
#[derive(Debug, Snafu)]
pub(crate) enum GatewayIssuerError {
    #[snafu(display("Origin CA loading or validation failed"))]
    OriginCa { source: rcgen::Error },
    #[snafu(display("Origin CA loading or validation failed"))]
    OriginCaPem {
        source: rustls_pki_types::pem::Error,
    },
    #[snafu(display("Origin CA loading or validation failed"))]
    InvalidOriginCa,
    #[snafu(display("Origin CA loading or validation failed"))]
    Certificate {
        source: x509_parser::asn1_rs::Err<x509_parser::error::X509Error>,
    },
    #[snafu(display("Origin CA loading or validation failed"))]
    CertificateExtension {
        source: x509_parser::error::X509Error,
    },
    #[snafu(display("Origin CA loading or validation failed"))]
    IdentityFile { source: crate::tls::TlsError },
    #[snafu(display("Origin CA loading or validation failed"))]
    TrustRootFile { source: std::io::Error },
    #[snafu(display("Origin CA issuing certificate and packaged trust root differ"))]
    TrustRootMismatch,
    #[cfg(test)]
    #[snafu(display("Gateway certificate issuance failed"))]
    TestConfig { source: crate::config::ConfigError },
    #[snafu(display("Gateway CSR is invalid"))]
    InvalidCsr,
    #[snafu(display("Gateway certificate issuance failed"))]
    IssuanceFailed { source: rcgen::Error },
    #[snafu(display("Gateway certificate issuance failed"))]
    InvalidValidity,
}

struct CsrPublicKey {
    raw: Vec<u8>,
}

impl PublicKeyData for CsrPublicKey {
    fn der_bytes(&self) -> &[u8] {
        &self.raw
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_ECDSA_P256_SHA256
    }
}

fn parse_csr_public_key(csr_der: &[u8]) -> Result<CsrPublicKey, GatewayIssuerError> {
    let (remainder, csr) =
        // Untrusted CSR validation has one domain rejection; parser or signature detail is irrelevant.
        X509CertificationRequest::from_der(csr_der).map_err(|_| GatewayIssuerError::InvalidCsr)?;
    if !remainder.is_empty()
        || csr.certification_request_info.version != X509Version::V1
        || csr.signature_algorithm.algorithm != OID_SIG_ECDSA_WITH_SHA256
    {
        return Err(GatewayIssuerError::InvalidCsr);
    }

    let subject_pki = &csr.certification_request_info.subject_pki;
    if subject_pki.algorithm.algorithm != OID_KEY_TYPE_EC_PUBLIC_KEY
        || subject_pki
            .algorithm
            .parameters
            .as_ref()
            .and_then(|parameters| parameters.as_oid().ok())
            .is_none_or(|curve| curve != OID_EC_P256)
    {
        return Err(GatewayIssuerError::InvalidCsr);
    }
    csr.verify_signature()
        // Untrusted CSR validation has one domain rejection; parser or signature detail is irrelevant.
        .map_err(|_| GatewayIssuerError::InvalidCsr)?;

    Ok(CsrPublicKey {
        raw: subject_pki.subject_public_key.data.to_vec(),
    })
}

fn parse_packaged_trust_root(
    encoded: Vec<u8>,
) -> Result<CertificateDer<'static>, GatewayIssuerError> {
    if parse_exact_certificate(&encoded) {
        return Ok(CertificateDer::from(encoded));
    }

    let certificates = CertificateDer::pem_slice_iter(&encoded)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| GatewayIssuerError::OriginCaPem { source })?;
    let [certificate] = certificates.as_slice() else {
        return Err(GatewayIssuerError::InvalidOriginCa);
    };
    Ok(certificate.clone())
}

fn parse_exact_certificate(der: &[u8]) -> bool {
    parse_x509_certificate(der).is_ok_and(|(remainder, _)| remainder.is_empty())
}

#[cfg(test)]
impl From<GatewayIssuerError> for crate::test_error::TestError {
    fn from(source: GatewayIssuerError) -> Self {
        crate::test_error::TestError::Gateway {
            source: super::GatewayError::IssuanceFailed { source },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::atomic::Ordering};

    use base64::Engine as _;
    use rcgen::{
        BasicConstraints, CustomExtension, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
        KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384,
    };
    use snafu::Snafu;
    use time::{Duration, OffsetDateTime};
    use uuid::Uuid;
    use x509_parser::{extensions::GeneralName, parse_x509_certificate};

    use super::{
        CertificateParams, DistinguishedName, GatewayIssuer, GatewayIssuerError, PrivatePkcs8KeyDer,
    };
    use crate::{component::gateway::GatewayComponent, config::GatewaySiteConfig};

    const GATEWAY_HOSTNAME: &str = "gateway.contest.example";
    const GATEWAY_NOT_AFTER: &str = "2099-01-02T00:00:00Z";
    const CONTEST_END: &str = "2099-01-01T00:00:00Z";

    #[derive(Debug, Snafu)]
    enum TestError {
        #[snafu(context(false), display("test infrastructure operation failed"))]
        Source {
            #[snafu(source(from(crate::test_error::TestError, Box::new)))]
            source: Box<crate::test_error::TestError>,
        },
        #[snafu(display("test setup failed"))]
        Setup,
        #[snafu(display("test assertion failed"))]
        Assertion,
    }

    struct TestCa {
        certificate_der: rustls_pki_types::CertificateDer<'static>,
        private_key_der: Vec<u8>,
    }

    impl TestCa {
        fn generate() -> Result<Self, TestError> {
            let mut params = CertificateParams::default();
            params.distinguished_name = DistinguishedName::new();
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
            let key = KeyPair::generate()
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
            let certificate = params
                .self_signed(&key)
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
            Ok(Self {
                certificate_der: certificate.der().clone(),
                private_key_der: key.serialize_der(),
            })
        }
    }

    struct TestDirectory {
        path: PathBuf,
    }

    impl TestDirectory {
        fn new() -> Result<Self, TestError> {
            let path = std::env::temp_dir()
                .join(format!("natsume-gateway-issuer-test-{}", Uuid::now_v7()));
            fs::create_dir(&path)
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
            Ok(Self { path })
        }

        fn write(&self, name: &str, contents: &[u8]) -> Result<PathBuf, TestError> {
            let path = self.path.join(name);
            fs::write(&path, contents)
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
            Ok(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn site() -> Result<GatewaySiteConfig, TestError> {
        GatewaySiteConfig::for_test(GATEWAY_HOSTNAME, GATEWAY_NOT_AFTER, CONTEST_END)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))
    }

    fn issuer(ca: &TestCa) -> Result<GatewayIssuer, TestError> {
        GatewayIssuer::new(
            &ca.certificate_der,
            &PrivatePkcs8KeyDer::from(ca.private_key_der.as_slice()),
            &ca.certificate_der,
            &site()?,
        )
        .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))
    }

    fn csr(params: &CertificateParams, key: &KeyPair) -> Result<Vec<u8>, TestError> {
        params
            .serialize_request(key)
            .map(|request| request.der().as_ref().to_vec())
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))
    }

    #[test]
    fn issuance_uses_only_the_fixed_gateway_profile() -> Result<(), TestError> {
        let ca = TestCa::generate()?;
        let issuer = issuer(&ca)?;
        let mut requested = CertificateParams::new(vec!["attacker.example".to_owned()])
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        requested
            .distinguished_name
            .push(DnType::CommonName, "attacker");
        requested.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        requested.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        requested.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        requested
            .custom_extensions
            .push(CustomExtension::from_oid_content(
                &[1, 3, 6, 1, 4, 1, 55555, 1],
                vec![5, 0],
            ));
        let subject_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        let csr_der = csr(&requested, &subject_key)?;
        let credential_id = Uuid::now_v7();
        let issued_at = OffsetDateTime::now_utc();

        GatewayIssuer::validate_csr(&csr_der)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        let leaf_der = issuer
            .issue(credential_id, &csr_der)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?
            .into_leaf_der();
        let (remainder, certificate) = parse_x509_certificate(&leaf_der)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        if !remainder.is_empty()
            || certificate.subject().iter().next().is_some()
            || certificate.raw_serial() != credential_id.as_bytes()
            || certificate.validity().not_after.to_datetime()
                != site()?.gateway_not_after().timestamp()
            || certificate.validity().not_before.to_datetime() < issued_at - Duration::minutes(6)
            || certificate.validity().not_before.to_datetime() > issued_at - Duration::minutes(4)
            || certificate
                .basic_constraints()
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?
                .is_none_or(|constraints| constraints.value.ca)
            || certificate
                .key_usage()
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?
                .is_none_or(|usage| !usage.value.digital_signature())
            || certificate
                .extended_key_usage()
                .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?
                .is_none_or(|usage| !usage.value.server_auth || usage.value.client_auth)
        {
            return Err(TestError::Assertion);
        }
        let san = certificate
            .subject_alternative_name()
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?
            .ok_or(TestError::Assertion)?;
        if san.value.general_names.as_slice() != [GeneralName::DNSName(GATEWAY_HOSTNAME)] {
            return Err(TestError::Assertion);
        }
        certificate
            .verify_signature(Some(ca_certificate(&ca)?.public_key()))
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))
    }

    #[test]
    fn malformed_tampered_and_non_p256_csrs_are_rejected() -> Result<(), TestError> {
        let params = CertificateParams::default();
        let p256_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        let valid = csr(&params, &p256_key)?;

        let mut trailing = valid.clone();
        trailing.push(0);
        let mut tampered = valid;
        let last = tampered.last_mut().ok_or(TestError::Setup)?;
        *last ^= 1;
        let p384_key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        let p384 = csr(&params, &p384_key)?;

        for invalid in [
            &[][..],
            trailing.as_slice(),
            tampered.as_slice(),
            p384.as_slice(),
        ] {
            let error = GatewayIssuer::validate_csr(invalid)
                .err()
                .ok_or(TestError::Assertion)?;
            if !matches!(error, GatewayIssuerError::InvalidCsr) {
                return Err(TestError::Assertion);
            }
        }
        Ok(())
    }

    #[test]
    fn authority_key_and_packaged_root_must_match() -> Result<(), TestError> {
        let ca = TestCa::generate()?;
        let other = TestCa::generate()?;
        let key_error = GatewayIssuer::new(
            &ca.certificate_der,
            &PrivatePkcs8KeyDer::from(other.private_key_der.as_slice()),
            &ca.certificate_der,
            &site()?,
        )
        .err()
        .ok_or(TestError::Assertion)?;
        if !matches!(key_error, GatewayIssuerError::InvalidOriginCa) {
            return Err(TestError::Assertion);
        }

        let root_error = GatewayIssuer::new(
            &ca.certificate_der,
            &PrivatePkcs8KeyDer::from(ca.private_key_der.as_slice()),
            &other.certificate_der,
            &site()?,
        )
        .err()
        .ok_or(TestError::Assertion)?;
        if !matches!(root_error, GatewayIssuerError::TrustRootMismatch) {
            return Err(TestError::Assertion);
        }
        Ok(())
    }

    #[test]
    fn load_accepts_a_single_pem_packaged_root() -> Result<(), TestError> {
        let ca = TestCa::generate()?;
        let directory = TestDirectory::new()?;
        let certificate_path = directory.write("origin-ca.der", ca.certificate_der.as_ref())?;
        let key_path = directory.write("origin-ca-key.pk8", &ca.private_key_der)?;
        let root_path =
            directory.write("local-origin-ca.crt", &pem(ca.certificate_der.as_ref()))?;

        GatewayIssuer::load(&certificate_path, &key_path, &root_path, &site()?)
            .map(|_| ())
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))
    }

    #[test]
    fn file_and_der_validation_agree_on_origin_materials() -> Result<(), TestError> {
        let ca = TestCa::generate()?;
        let other = TestCa::generate()?;
        let directory = TestDirectory::new()?;
        let certificate_path = directory.write("origin-ca.der", ca.certificate_der.as_ref())?;
        let site = site()?;

        for (key, root, expected_error) in [
            (&ca.private_key_der, &ca.certificate_der, None),
            (
                &other.private_key_der,
                &ca.certificate_der,
                Some("Origin CA loading or validation failed"),
            ),
            (
                &ca.private_key_der,
                &other.certificate_der,
                Some("Origin CA issuing certificate and packaged trust root differ"),
            ),
        ] {
            let key_path = directory.write("origin-ca-key.pk8", key)?;
            for encoded_root in [root.as_ref().to_vec(), pem(root.as_ref())] {
                let root_path = directory.write("local-origin-ca.crt", &encoded_root)?;
                let file_result = GatewayComponent::validate_files(
                    &certificate_path,
                    &key_path,
                    &root_path,
                    &site,
                );
                let der_result = GatewayComponent::validate_der(
                    &ca.certificate_der,
                    &PrivatePkcs8KeyDer::from(key.as_slice()),
                    root,
                    &site,
                );
                let file_error = file_result.err().map(|error| error.to_string());
                let der_error = der_result.err().map(|error| error.to_string());
                assert_eq!(
                    file_error.as_deref(),
                    expected_error,
                    "file validation must preserve the expected rejection"
                );
                assert_eq!(
                    der_error, file_error,
                    "DER and file validation must accept or reject the same materials"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn validation_does_not_increment_the_issue_counter() -> Result<(), TestError> {
        let (issuer, issue_count) = GatewayIssuer::for_test()
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        let params = CertificateParams::default();
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        let csr_der = csr(&params, &key)?;

        GatewayIssuer::validate_csr(&csr_der)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        if issue_count.load(Ordering::Relaxed) != 0 {
            return Err(TestError::Assertion);
        }
        issuer
            .issue(Uuid::now_v7(), &csr_der)
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        if issue_count.load(Ordering::Relaxed) != 1 {
            return Err(TestError::Assertion);
        }
        Ok(())
    }

    fn ca_certificate(
        ca: &TestCa,
    ) -> Result<x509_parser::certificate::X509Certificate<'_>, TestError> {
        let (remainder, certificate) = parse_x509_certificate(ca.certificate_der.as_ref())
            .map_err(|source| TestError::from(crate::test_error::TestError::from(source)))?;
        if !remainder.is_empty() {
            return Err(TestError::Setup);
        }
        Ok(certificate)
    }

    fn pem(der: &[u8]) -> Vec<u8> {
        let encoded = base64::engine::general_purpose::STANDARD.encode(der);
        format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n").into_bytes()
    }
}
