use std::{fs, io, sync::Arc};

use natsume_workstation_ipc::diagnostics::{
    DiagnosticCode, DiagnosticConnectionPurpose, DiagnosticStage, DiagnosticStatus,
};
use natsume_workstation_protocol::{CONTROL_ROUTE, CONTROL_SUBPROTOCOL};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::{CertificateDer, pem::PemObject as _};
use serde::Deserialize;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::{
    Connector, connect_async_tls_with_config,
    tungstenite::{
        Error as WebSocketError,
        client::IntoClientRequest as _,
        error::{ProtocolError, TlsError},
        protocol::WebSocketConfig,
    },
};

use crate::{CanonicalEndpoint, diagnostics::Diagnostics};

use super::{
    super::{ControlIdentity, ControlLoopError},
    MAX_MESSAGE_BYTES, Socket,
};

const CLIENT_CONFIG_PATH: &str = "/etc/natsume/config.toml";
const CONTROL_ROOT_PATH: &str = "/etc/natsume/trust/control-ca.crt";
pub(super) const INITIAL_RECONNECT_WINDOW_MS: u32 = 5_000;
const MAX_RECONNECT_WINDOW_MS: u32 = 30_000;
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Immutable endpoint and pinned TLS material shared by reconnect attempts.
pub(super) struct ConnectionSettings {
    pub(super) endpoint: CanonicalEndpoint,
    pub(super) tls: Arc<ClientConfig>,
    pub(super) trust_fingerprint: String,
}

/// Retained by the connection loop across transport, handshake and short Active failures.
pub(super) struct ReconnectBackoff {
    pub(super) window_ms: u32,
}

impl ReconnectBackoff {
    pub(super) fn new() -> Self {
        Self {
            window_ms: INITIAL_RECONNECT_WINDOW_MS,
        }
    }

    pub(super) fn delay(&self, sample: u32) -> Duration {
        Duration::from_millis(u64::from(sample % (self.window_ms + 1)))
    }

    pub(super) async fn wait(&self, diagnostics: &mut Diagnostics) -> Result<(), ControlLoopError> {
        let sample = getrandom::u32().map_err(|_| ControlLoopError::ReconnectEntropy)?;
        let delay = self.delay(sample);
        diagnostics.update(|report| {
            report.connection.retry_delay_ms = Some(duration_millis(delay));
        });
        tokio::time::sleep(delay).await;
        Ok(())
    }

    pub(super) fn advance(&mut self) {
        self.window_ms = (self.window_ms * 2).min(MAX_RECONNECT_WINDOW_MS);
    }
}

#[derive(Deserialize)]
pub(super) struct ProductionConfig {
    pub(super) server: CanonicalEndpoint,
}

impl ConnectionSettings {
    pub(super) fn production(diagnostics: &mut Diagnostics) -> Result<Self, ControlLoopError> {
        let encoded = fs::read_to_string(CLIENT_CONFIG_PATH)
            .map_err(|_| ControlLoopError::EndpointConfiguration)?;
        let config = toml::from_str::<ProductionConfig>(&encoded)
            .map_err(|_| ControlLoopError::EndpointConfiguration)?;
        let endpoint = config.server;
        diagnostics.update(|report| {
            report.connection.endpoint_ip = Some(endpoint.ip.to_string());
            report.connection.endpoint_port = Some(endpoint.port.get());
        });

        let encoded =
            fs::read(CONTROL_ROOT_PATH).map_err(|_| ControlLoopError::TrustRootConfiguration)?;
        let mut certificates = CertificateDer::pem_slice_iter(&encoded);
        let trust_root = certificates
            .next()
            .ok_or(ControlLoopError::TrustRootConfiguration)?
            .map_err(|_| ControlLoopError::TrustRootConfiguration)?;
        if certificates.next().is_some() {
            return Err(ControlLoopError::TrustRootConfiguration);
        }
        let trust_fingerprint = {
            use sha2::Digest as _;
            hex::encode(sha2::Sha256::digest(trust_root.as_ref()))
        };
        diagnostics.update(|report| {
            report.connection.trust_root_sha256 = Some(trust_fingerprint.clone());
        });
        let mut roots = RootCertStore::empty();
        roots
            .add(trust_root)
            .map_err(|_| ControlLoopError::TrustRootConfiguration)?;
        let tls = Self::client_tls(roots)?;
        Ok(Self {
            endpoint,
            tls: Arc::new(tls),
            trust_fingerprint,
        })
    }

    pub(super) fn client_tls(roots: RootCertStore) -> Result<ClientConfig, ControlLoopError> {
        let mut tls = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| ControlLoopError::Tls)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(tls)
    }

    pub(super) fn origin(&self) -> String {
        control_url(self.endpoint)
            .trim_end_matches(CONTROL_ROUTE)
            .replacen("wss://", "https://", 1)
    }

    pub(super) fn presentation_scope(&self, identity: &ControlIdentity) -> Option<String> {
        use sha2::Digest as _;
        let device = identity.manifest.device_id()?;
        Some(hex::encode(sha2::Sha256::digest(format!(
            "{}|{}|{}|{}",
            self.origin(),
            self.trust_fingerprint,
            device,
            hex::encode(identity.key.public_key())
        ))))
    }

    pub(super) async fn connect(&self) -> Result<Socket, ConnectFailure> {
        let mut request = control_url(self.endpoint)
            .into_client_request()
            .map_err(|error| classify_connect_error(&error))?;
        request.headers_mut().insert(
            "sec-websocket-protocol",
            CONTROL_SUBPROTOCOL
                .parse()
                .map_err(|_| ConnectFailure::new(DiagnosticCode::WebsocketConnectionFailed))?,
        );
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_MESSAGE_BYTES));
        let (socket, response) = timeout(
            CONNECT_TIMEOUT,
            connect_async_tls_with_config(
                request,
                Some(config),
                // Send each control handshake message immediately (TCP_NODELAY).
                true,
                Some(Connector::Rustls(Arc::clone(&self.tls))),
            ),
        )
        .await
        .map_err(|_| ConnectFailure::new(DiagnosticCode::ConnectTimeout))?
        .map_err(|error| classify_connect_error(&error))?;
        if response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok())
            != Some(CONTROL_SUBPROTOCOL)
        {
            return Err(ConnectFailure {
                code: DiagnosticCode::WebsocketSubprotocolMismatch,
                http_status: Some(response.status().as_u16()),
            });
        }
        Ok(socket)
    }
}

/// Bounded transport evidence: never retain peer text, headers or response bodies.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ConnectFailure {
    pub(super) code: DiagnosticCode,
    pub(super) http_status: Option<u16>,
}

impl ConnectFailure {
    pub(super) fn new(code: DiagnosticCode) -> Self {
        Self {
            code,
            http_status: None,
        }
    }
}

fn classify_tls_error(error: &rustls::Error) -> DiagnosticCode {
    match error {
        rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
            DiagnosticCode::TlsCertificateInvalid
        }
        _ => DiagnosticCode::TlsHandshakeFailed,
    }
}

pub(super) fn classify_connect_error(error: &WebSocketError) -> ConnectFailure {
    let code = match error {
        WebSocketError::Io(error) => {
            // tokio-rustls embeds its typed error directly in io::Error.
            // Do not traverse sources or inspect error strings.
            if let Some(tls) = error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
            {
                classify_tls_error(tls)
            } else {
                match error.kind() {
                    io::ErrorKind::ConnectionRefused => DiagnosticCode::TcpConnectionRefused,
                    io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                        DiagnosticCode::TcpNetworkUnreachable
                    }
                    _ => DiagnosticCode::TcpConnectionFailed,
                }
            }
        }
        WebSocketError::Tls(TlsError::Rustls(error)) => classify_tls_error(error),
        WebSocketError::Tls(_) => DiagnosticCode::TlsHandshakeFailed,
        WebSocketError::Http(response) => {
            return ConnectFailure {
                code: DiagnosticCode::WebsocketUpgradeFailed,
                http_status: Some(response.status().as_u16()),
            };
        }
        WebSocketError::Protocol(ProtocolError::SecWebSocketSubProtocolError(_)) => {
            DiagnosticCode::WebsocketSubprotocolMismatch
        }
        _ => DiagnosticCode::WebsocketConnectionFailed,
    };
    ConnectFailure::new(code)
}

pub(super) fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

pub(super) fn begin_attempt(diagnostics: &mut Diagnostics, identity: &ControlIdentity) {
    diagnostics.update(|report| {
        let connection = &mut report.connection;
        connection.attempt = connection.attempt.saturating_add(1);
        connection.attempt_duration_ms = None;
        connection.retry_delay_ms = None;
        connection.local_ip = None;
        connection.http_status = None;
        connection.handshake_step = None;
        connection.peer_error_code = None;
        connection.purpose = Some(if identity.is_enrolling() {
            DiagnosticConnectionPurpose::Enrollment
        } else {
            DiagnosticConnectionPurpose::Resume
        });
        connection.device_id = identity.manifest.device_id().map(|id| id.to_string());
    });
    diagnostics.set_stage(DiagnosticStage::Connecting, DiagnosticStatus::Retrying);
}

pub(super) fn control_url(endpoint: CanonicalEndpoint) -> String {
    match endpoint.ip {
        std::net::IpAddr::V4(ip) => {
            format!("wss://{ip}:{}{CONTROL_ROUTE}", endpoint.port)
        }
        std::net::IpAddr::V6(ip) => {
            format!("wss://[{ip}]:{}{CONTROL_ROUTE}", endpoint.port)
        }
    }
}
