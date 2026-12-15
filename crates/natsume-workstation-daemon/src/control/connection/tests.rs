mod observability;
use natsume_workstation_protocol::generated::{
    BindingAccessTarget, BindingNegotiationIntent, ConcreteTargetState, ForegroundTarget,
    GatewayCredentialIntent, GatewayTarget, HomeTarget, RuntimeConfigTarget, ServerIntentState,
    SessionControlTarget,
};
use std::os::unix::fs::MetadataExt as _;
use uuid::Uuid;

use super::*;

use std::{fs, io, sync::Arc};

use futures_util::SinkExt as _;
use natsume_workstation_ipc::diagnostics::{
    DiagnosticCode, DiagnosticConnectionPurpose, DiagnosticStage, DiagnosticStatus,
};
use natsume_workstation_protocol::generated::{
    ClientActiveEnvelope, ClientStateSnapshot, ServerActiveEnvelope, ServerStateSnapshot,
    client_active_envelope, server_active_envelope,
};
use prost::Message as _;
use rustls::RootCertStore;
use tokio::{
    net::TcpStream,
    task::JoinHandle,
    time::{Duration, Instant, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{
        Error as WebSocketError,
        error::{ProtocolError, TlsError},
    },
};
use tracing::instrument::WithSubscriber as _;

use crate::{
    CanonicalEndpoint,
    diagnostics::Diagnostics,
    reconcile::{
        SnapshotError, ValidatedSnapshot, observability::TargetMetadata, validate_server_snapshot,
    },
};

use super::{
    super::ControlLoopError,
    framing::{ActiveInput, decode_active},
    plan::{CurrentPlan, ObservedTarget, PendingPlan, RetrySchedule, target_is_redundant},
    transport::{
        CONNECT_TIMEOUT, ConnectFailure, ConnectionSettings, INITIAL_RECONNECT_WINDOW_MS,
        ProductionConfig, ReconnectBackoff, begin_attempt, classify_connect_error, control_url,
        duration_millis,
    },
};

use crate::reconcile::tests::{Fixture, HelperState, fixture, snapshot};
use tokio_tungstenite::tungstenite::{Message as WsMessage, protocol::Role};

#[test]
fn connect_classification_retains_only_fixed_codes_and_http_status()
-> Result<(), Box<dyn std::error::Error>> {
    use tokio_tungstenite::tungstenite::{error::SubProtocolError, http::Response};
    let cases = [
        (
            WebSocketError::Io(io::Error::new(io::ErrorKind::ConnectionRefused, "SECRET")),
            DiagnosticCode::TcpConnectionRefused,
        ),
        (
            WebSocketError::Io(io::Error::from(io::ErrorKind::NetworkUnreachable)),
            DiagnosticCode::TcpNetworkUnreachable,
        ),
        (
            WebSocketError::Io(io::Error::from(io::ErrorKind::HostUnreachable)),
            DiagnosticCode::TcpNetworkUnreachable,
        ),
        (
            WebSocketError::Io(io::Error::other("SECRET")),
            DiagnosticCode::TcpConnectionFailed,
        ),
        (
            WebSocketError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
            )),
            DiagnosticCode::TlsCertificateInvalid,
        ),
        (
            WebSocketError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                rustls::Error::General("SECRET".to_owned()),
            )),
            DiagnosticCode::TlsHandshakeFailed,
        ),
        (
            WebSocketError::Tls(TlsError::Rustls(Box::new(
                rustls::Error::NoCertificatesPresented,
            ))),
            DiagnosticCode::TlsCertificateInvalid,
        ),
        (
            WebSocketError::Tls(TlsError::InvalidDnsName),
            DiagnosticCode::TlsHandshakeFailed,
        ),
        (
            WebSocketError::Protocol(ProtocolError::SecWebSocketSubProtocolError(
                SubProtocolError::InvalidSubProtocol,
            )),
            DiagnosticCode::WebsocketSubprotocolMismatch,
        ),
        (
            WebSocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake),
            DiagnosticCode::WebsocketConnectionFailed,
        ),
    ];
    let mut diagnostics = Diagnostics::disabled();
    for (error, expected) in cases {
        let failure = classify_connect_error(&error);
        assert_eq!(failure, ConnectFailure::new(expected));
        diagnostics.failure(failure.code, DiagnosticStatus::Retrying);
        assert!(!serde_json::to_string(diagnostics.report())?.contains("SECRET"));
    }
    let error = WebSocketError::Http(Box::new(
        Response::builder()
            .status(403)
            .header("x-secret", "SECRET_HEADER")
            .body(Some(b"SECRET_BODY".to_vec()))?,
    ));
    let failure = classify_connect_error(&error);
    assert_eq!(
        failure,
        ConnectFailure {
            code: DiagnosticCode::WebsocketUpgradeFailed,
            http_status: Some(403)
        }
    );
    diagnostics.update(|report| report.connection.http_status = failure.http_status);
    diagnostics.failure(failure.code, DiagnosticStatus::Retrying);
    let encoded = serde_json::to_string(diagnostics.report())?;
    assert!(encoded.contains("403"));
    assert!(!encoded.contains("SECRET"));
    Ok(())
}

async fn tls_connect_fixture(
    trusted: bool,
) -> Result<
    (
        ConnectionSettings,
        tokio::net::TcpListener,
        tokio_rustls::TlsAcceptor,
    ),
    Box<dyn std::error::Error>,
> {
    let certificate = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])?;
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(
        vec![certificate.cert.der().clone()],
        rustls_pki_types::PrivatePkcs8KeyDer::from(certificate.signing_key.serialize_der()).into(),
    )?;
    let mut roots = RootCertStore::empty();
    if trusted {
        roots.add(certificate.cert.der().clone())?;
    }
    let client = ConnectionSettings::client_tls(roots)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let settings = ConnectionSettings {
        endpoint: CanonicalEndpoint {
            ip: address.ip(),
            port: address.port().try_into()?,
        },
        tls: Arc::new(client),
        trust_fingerprint: "unused".to_owned(),
    };
    Ok((
        settings,
        listener,
        tokio_rustls::TlsAcceptor::from(Arc::new(server)),
    ))
}

#[tokio::test]
async fn real_tls_certificate_rejection_is_classified_without_relaxing_trust()
-> Result<(), Box<dyn std::error::Error>> {
    let (settings, listener, acceptor) = tls_connect_fixture(false).await?;
    let peer = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        acceptor.accept(tcp).await
    });
    assert!(matches!(
        settings.connect().await,
        Err(ConnectFailure {
            code: DiagnosticCode::TlsCertificateInvalid,
            http_status: None
        })
    ));
    assert!(peer.await?.is_err());
    Ok(())
}

#[tokio::test]
async fn control_socket_uses_hybrid_tls_and_sends_small_frames_immediately() {
    use natsume_workstation_protocol::CONTROL_SUBPROTOCOL;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    let (settings, listener, acceptor) = tls_connect_fixture(true)
        .await
        .unwrap_or_else(|error| panic!("TLS fixture: {error}"));
    let peer = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let tls = acceptor.accept(tcp).await?;
        tokio_tungstenite::accept_hdr_async(tls, |_: &Request, mut response: Response| {
            response.headers_mut().insert(
                "sec-websocket-protocol",
                tokio_tungstenite::tungstenite::http::HeaderValue::from_static(CONTROL_SUBPROTOCOL),
            );
            Ok(response)
        })
        .await
        .map_err(io::Error::other)
    });
    let socket = settings
        .connect()
        .await
        .unwrap_or_else(|error| panic!("control connect: {error:?}"));
    let MaybeTlsStream::Rustls(tls) = socket.get_ref() else {
        panic!("control requires TLS");
    };
    let (tcp, connection) = tls.get_ref();
    assert!(matches!(tcp.nodelay(), Ok(true)));
    assert_eq!(
        connection.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    assert_eq!(
        connection
            .negotiated_key_exchange_group()
            .map(rustls::crypto::SupportedKxGroup::name),
        Some(rustls::NamedGroup::X25519MLKEM768)
    );
    assert!(matches!(peer.await, Ok(Ok(_))));
}

#[tokio::test]
async fn real_websocket_http_rejection_retains_status_without_peer_content()
-> Result<(), Box<dyn std::error::Error>> {
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    let (settings, listener, acceptor) = tls_connect_fixture(true).await?;
    let peer = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let tls = acceptor.accept(tcp).await?;
        let callback = |_: &Request, _: Response| {
            Err(tokio_tungstenite::tungstenite::http::Response::builder()
                .status(403)
                .header("x-secret", "SECRET_HEADER")
                .body(Some("SECRET_BODY".to_owned()))
                .unwrap_or_else(|error| panic!("response: {error}")))
        };
        tokio_tungstenite::accept_hdr_async(tls, callback)
            .await
            .map_err(io::Error::other)
    });
    let Err(failure) = settings.connect().await else {
        return Err("rejected connection succeeded".into());
    };
    assert_eq!(
        failure,
        ConnectFailure {
            code: DiagnosticCode::WebsocketUpgradeFailed,
            http_status: Some(403)
        }
    );
    let mut diagnostics = Diagnostics::disabled();
    diagnostics.update(|report| report.connection.http_status = failure.http_status);
    diagnostics.failure(failure.code, DiagnosticStatus::Retrying);
    assert!(!serde_json::to_string(diagnostics.report())?.contains("SECRET"));
    assert!(peer.await?.is_err());
    Ok(())
}

#[tokio::test]
async fn real_websocket_missing_subprotocol_is_still_rejected()
-> Result<(), Box<dyn std::error::Error>> {
    let (settings, listener, acceptor) = tls_connect_fixture(true).await?;
    let peer = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let tls = acceptor.accept(tcp).await?;
        tokio_tungstenite::accept_async(tls)
            .await
            .map_err(io::Error::other)
    });
    assert!(matches!(
        settings.connect().await,
        Err(ConnectFailure {
            code: DiagnosticCode::WebsocketSubprotocolMismatch,
            ..
        })
    ));
    let _socket = peer.await??;
    Ok(())
}

#[test]
fn new_attempt_clears_peer_metadata_but_uses_installed_identity()
-> Result<(), Box<dyn std::error::Error>> {
    use natsume_workstation_ipc::diagnostics::DiagnosticHandshakeStep;
    use natsume_workstation_protocol::generated::EnrollmentAuthority;
    let directory = tempfile::tempdir()?;
    let machine = Uuid::from_u128(0xa9aa_9d04_3ece_5567_8260_9109_30ff_5e03);
    let mut identity = crate::control::load_or_create_identity(directory.path(), machine)?;
    let mut diagnostics = Diagnostics::disabled();
    begin_attempt(&mut diagnostics, &identity);
    assert_eq!(
        diagnostics.report().connection.purpose,
        Some(DiagnosticConnectionPurpose::Enrollment)
    );
    assert_eq!(diagnostics.report().connection.attempt, 1);
    let device = Uuid::now_v7();
    identity.install_authority(&EnrollmentAuthority {
        device_id: device.to_string(),
    })?;
    diagnostics.update(|report| {
        let connection = &mut report.connection;
        connection.local_ip = Some("127.0.0.1".to_owned());
        connection.http_status = Some(403);
        connection.peer_error_code = Some("DENIED".to_owned());
        connection.handshake_step = Some(DiagnosticHandshakeStep::Denied);
        connection.attempt_duration_ms = Some(12);
        connection.retry_delay_ms = Some(1234);
    });
    begin_attempt(&mut diagnostics, &identity);
    let connection = &diagnostics.report().connection;
    assert_eq!(connection.attempt, 2);
    assert_eq!(
        connection.purpose,
        Some(DiagnosticConnectionPurpose::Resume)
    );
    assert_eq!(
        connection.device_id.as_deref(),
        Some(device.to_string().as_str())
    );
    assert_eq!(connection.local_ip, None);
    assert_eq!(connection.http_status, None);
    assert_eq!(connection.peer_error_code, None);
    assert_eq!(connection.handshake_step, None);
    assert_eq!(connection.attempt_duration_ms, None);
    assert_eq!(connection.retry_delay_ms, None);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn reconnect_wait_is_not_reported_as_upcoming_after_connecting_or_active()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let machine = Uuid::from_u128(0xa9aa_9d04_3ece_5567_8260_9109_30ff_5e03);
    let identity = crate::control::load_or_create_identity(directory.path(), machine)?;
    let mut diagnostics = Diagnostics::disabled();
    ReconnectBackoff::new().wait(&mut diagnostics).await?;
    assert!(
        diagnostics
            .report()
            .connection
            .retry_delay_ms
            .is_some_and(|delay| delay <= u64::from(INITIAL_RECONNECT_WINDOW_MS))
    );
    begin_attempt(&mut diagnostics, &identity);
    assert_eq!(diagnostics.report().connection.retry_delay_ms, None);
    diagnostics.set_stage(DiagnosticStage::Handshake, DiagnosticStatus::Retrying);
    assert_eq!(diagnostics.report().connection.retry_delay_ms, None);
    diagnostics.reset_failures();
    diagnostics.set_stage(DiagnosticStage::Active, DiagnosticStatus::Active);
    assert_eq!(diagnostics.report().connection.retry_delay_ms, None);
    Ok(())
}

#[tokio::test]
async fn connect_keeps_one_deadline_for_a_silent_tls_peer() -> Result<(), Box<dyn std::error::Error>>
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let tls = ConnectionSettings::client_tls(RootCertStore::empty())?;
    let settings = ConnectionSettings {
        endpoint: CanonicalEndpoint {
            ip: address.ip(),
            port: address.port().try_into()?,
        },
        tls: Arc::new(tls),
        trust_fingerprint: "unused".to_owned(),
    };
    let connect = tokio::spawn(async move { settings.connect().await });
    let (_peer, _) = listener.accept().await?;
    tokio::time::pause();
    tokio::time::advance(CONNECT_TIMEOUT).await;
    let result = connect.await?;
    tokio::time::resume();
    assert!(matches!(
        result,
        Err(ConnectFailure {
            code: DiagnosticCode::ConnectTimeout,
            http_status: None
        })
    ));
    Ok(())
}

struct ActiveFixture {
    resources: Fixture,
    socket: WebSocketStream<TcpStream>,
    pump: JoinHandle<Result<bool, ControlLoopError>>,
    session_id: [u8; 16],
}

impl Drop for ActiveFixture {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

impl ActiveFixture {
    async fn finish(&mut self, limit: Duration) -> Result<bool, ControlLoopError> {
        let ended = timeout(limit, &mut self.pump).await;
        let Ok(Ok(result)) = ended else {
            panic!("control task did not finish normally: {ended:?}");
        };
        result
    }

    async fn target(
        &mut self,
        target: ServerStateSnapshot,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.socket
            .send(WsMessage::Binary(
                ServerActiveEnvelope {
                    session_id: self.session_id.to_vec(),
                    body: Some(server_active_envelope::Body::ServerState(target)),
                }
                .encode_to_vec()
                .into(),
            ))
            .await?;
        Ok(())
    }

    async fn next_snapshot(&mut self) -> Result<ClientStateSnapshot, Box<dyn std::error::Error>> {
        loop {
            let message = timeout(Duration::from_secs(10), self.socket.next())
                .await?
                .ok_or("control connection closed")??;
            match message {
                WsMessage::Binary(bytes) => {
                    let envelope = ClientActiveEnvelope::decode(bytes.as_ref())?;
                    assert_eq!(envelope.session_id, self.session_id);
                    if let Some(client_active_envelope::Body::ClientState(snapshot)) = envelope.body
                    {
                        return Ok(snapshot);
                    }
                }
                WsMessage::Ping(bytes) => self.socket.send(WsMessage::Pong(bytes)).await?,
                _ => return Err("unexpected control message".into()),
            }
        }
    }
}

async fn active_fixture(state: HelperState) -> Result<ActiveFixture, Box<dyn std::error::Error>> {
    let mut active = start_active(fixture(state).await?, None).await?;
    active.next_snapshot().await?;
    Ok(active)
}

async fn start_active(
    resources: Fixture,
    local: Option<LocalSnapshotTask>,
) -> io::Result<ActiveFixture> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let client = TcpStream::connect(listener.local_addr()?).await?;
    let (server, _) = listener.accept().await?;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    let client =
        WebSocketStream::from_raw_socket(MaybeTlsStream::Plain(client), Role::Client, None).await;
    let socket = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    let session_id = *Uuid::now_v7().as_bytes();
    let snapshots = Arc::clone(&resources.snapshots);
    let (started, ready) = tokio::sync::oneshot::channel();
    let pump = tokio::spawn(
        async move {
            let _ = started.send(());
            run_active(client, session_id, snapshots, local, None, &mut 0).await
        }
        .with_current_subscriber(),
    );
    ready.await.map_err(io::Error::other)?;
    Ok(ActiveFixture {
        resources,
        socket,
        pump,
        session_id,
    })
}

#[tokio::test]
async fn incident_only_changes_are_acknowledged_once_without_a_new_resource_plan() {
    use natsume_workstation_protocol::generated::{Incident, IncidentBoard, IncidentUpdate};

    let mut active = active_fixture(HelperState::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let mut target = snapshot();
    let mut board = IncidentBoard {
        revision: 0,
        server_time_ms: 1_800_000_000_000,
        incidents: vec![],
    };
    target.incidents = Some(board.clone());
    active
        .target(target.clone())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let mut expected = active
        .next_snapshot()
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(expected.incident_revision, 0);
    // Acknowledge the first plan and let the agreed resource target become idle.
    active
        .target(target.clone())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        timeout(Duration::from_millis(150), active.next_snapshot())
            .await
            .is_err()
    );
    let queries = || {
        active
            .resources
            .helper
            .lock()
            .unwrap_or_else(|e| panic!("{e}"))
            .session_queries
    };
    let before = queries();
    board.revision = 1;
    board.incidents.push(Incident {
        incident_id: Uuid::now_v7().to_string(),
        title: "Judging".into(),
        updates: vec![IncidentUpdate {
            revision: 1,
            status: "investigating".into(),
            message: "Please wait.".into(),
            created_at_unix_ms: board.server_time_ms,
        }],
    });
    target.incidents = Some(board);
    active
        .target(target.clone())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    expected.incident_revision = 1;
    assert_eq!(
        active
            .next_snapshot()
            .await
            .unwrap_or_else(|e| panic!("{e}")),
        expected
    );
    active
        .target(target)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        timeout(Duration::from_millis(100), active.next_snapshot())
            .await
            .is_err()
    );
    assert_eq!(
        active
            .resources
            .helper
            .lock()
            .unwrap_or_else(|e| panic!("{e}"))
            .session_queries,
        before
    );
    assert!(!active.pump.is_finished());
}

#[tokio::test]
async fn local_safety_observation_continues_while_waiting_for_the_server()
-> Result<(), Box<dyn std::error::Error>> {
    let mut active = active_fixture(HelperState::default()).await?;
    active.target(snapshot()).await?;
    active.next_snapshot().await?;
    // Leave the ClientState unanswered. Only the local observation changes.
    active
        .resources
        .helper
        .lock()
        .map_err(|_| "fixture lock")?
        .session_state = Some(natsume_workstation_ipc::GraphicalSessionState::Ambiguous);
    tokio::time::pause();
    tokio::time::advance(HEARTBEAT_INTERVAL).await;
    tokio::time::resume();
    let actual = active
        .next_snapshot()
        .await?
        .actual
        .ok_or("missing actual")?;
    assert_eq!(
        actual
            .session_control
            .ok_or("missing Session")?
            .session_state,
        i32::from(natsume_workstation_protocol::generated::SessionState::Ambiguous)
    );
    assert!(!active.pump.is_finished());
    Ok(())
}

#[test]
fn reconnect_windows_grow_to_a_cap_and_allow_the_full_delay_range() {
    let mut backoff = ReconnectBackoff::new();
    for window in [5_000, 10_000, 20_000, 30_000, 30_000] {
        let ceiling = Duration::from_millis(u64::from(window));
        assert_eq!(backoff.delay(0), Duration::ZERO);
        assert_eq!(backoff.delay(window), ceiling);
        assert!(backoff.delay(u32::MAX) <= ceiling);
        backoff.advance();
    }
}

#[tokio::test(start_paused = true)]
async fn initial_reconnect_wait_does_not_consume_the_first_retry_window()
-> Result<(), ControlLoopError> {
    let backoff = ReconnectBackoff::new();
    let started = Instant::now();
    let mut diagnostics = Diagnostics::disabled();
    backoff.wait(&mut diagnostics).await?;
    assert_eq!(
        diagnostics.report().connection.retry_delay_ms,
        Some(duration_millis(started.elapsed()))
    );
    assert!(started.elapsed() <= Duration::from_secs(5));
    assert_eq!(backoff.window_ms, 5_000);
    Ok(())
}

#[test]
fn reconnect_attempts_are_spread_across_a_600_device_outage()
-> Result<(), Box<dyn std::error::Error>> {
    use sha2::{Digest as _, Sha256};

    let mut startup = [0_u32; 6];
    let mut attempts_per_second = [0_u32; 120];
    for device in 0..600 {
        let mut backoff = ReconnectBackoff::new();
        let mut elapsed = Duration::ZERO;
        for attempt in 0.. {
            // Fixed independent samples keep this distribution check reproducible.
            let digest = Sha256::digest(format!("{device}:{attempt}").as_bytes());
            let sample = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
            elapsed += backoff.delay(sample);
            if elapsed >= Duration::from_mins(2) {
                break;
            }
            let second = usize::try_from(elapsed.as_secs())?;
            attempts_per_second[second] += 1;
            if attempt == 0 {
                startup[second] += 1;
            } else {
                backoff.advance();
            }
        }
    }
    assert_eq!(startup.iter().sum::<u32>(), 600);
    assert!(startup[..5].iter().all(|count| (60..180).contains(count)));
    let peak = attempts_per_second
        .into_iter()
        .max()
        .ok_or("empty timeline")?;
    // Fixed five-second waits put all 600 attempts in the same second.
    assert!(
        peak < 300,
        "reconnect attempts clustered: {attempts_per_second:?}"
    );
    println!("600-device simulation: startup per second = {startup:?}; peak = {peak}/s");
    Ok(())
}

#[tokio::test]
async fn active_stability_requires_valid_traffic_after_sixty_seconds()
-> Result<(), Box<dyn std::error::Error>> {
    for (later_seconds, ending, expected) in [
        (10, "pong", false),
        (26, "pong", true),
        (26, "target", true),
        (26, "stale_pong", false),
        (26, "invalid_target", false),
    ] {
        // Hold local observation so the clock jumps cannot expire an unrelated Helper call.
        let resources = fixture(HelperState::default()).await?;
        let local = tokio::spawn(std::future::pending());
        let release = local.abort_handle();
        let mut active = start_active(resources, Some(local)).await?;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(35)).await;
        tokio::time::resume();
        active.target(snapshot()).await?;
        active.resources.wait_for_plan().await?;

        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(later_seconds)).await;
        tokio::time::resume();
        let final_message = match ending {
            "pong" => WsMessage::Pong(active.session_id.to_vec().into()),
            "stale_pong" => WsMessage::Pong(vec![0; 16].into()),
            "target" | "invalid_target" => WsMessage::Binary(
                ServerActiveEnvelope {
                    session_id: active.session_id.to_vec(),
                    body: Some(server_active_envelope::Body::ServerState(
                        if ending == "target" {
                            snapshot()
                        } else {
                            ServerStateSnapshot::default()
                        },
                    )),
                }
                .encode_to_vec()
                .into(),
            ),
            _ => return Err("unknown test ending".into()),
        };
        active.socket.feed(final_message).await?;
        active.socket.feed(WsMessage::Close(None)).await?;
        active.socket.flush().await?;
        timeout(Duration::from_secs(10), async {
            while matches!(active.socket.next().await, Some(Ok(_))) {}
        })
        .await?;
        release.abort();
        let stable = active.finish(Duration::from_secs(10)).await?;
        assert_eq!(
            stable,
            expected,
            "{ending} after {} seconds",
            35 + later_seconds
        );
    }
    Ok(())
}

#[tokio::test]
async fn system_bus_loss_ends_an_idle_active_lease() {
    let Ok((resources, _)) = crate::reconcile::tests::ready_fixture().await else {
        panic!("ready fixture failed");
    };
    let initial = tokio::spawn(async { Ok(ClientStateSnapshot::default()) });
    let Ok(mut active) = start_active(resources, Some(initial)).await else {
        panic!("active control fixture failed");
    };
    assert!(active.next_snapshot().await.is_ok());
    assert!(!active.resources.caddy_blocked().await);
    assert!(active.resources.bus.kill().await.is_ok());
    let ended = active.finish(Duration::from_secs(2)).await;
    assert!(
        matches!(ended, Err(ControlLoopError::SystemBusClosed)),
        "expected supervised recovery after system bus closure: {ended:?}"
    );
    assert!(active.resources.caddy_blocked().await);
}

#[tokio::test]
async fn a_silent_active_session_does_not_earn_a_backoff_reset()
-> Result<(), Box<dyn std::error::Error>> {
    let mut active = active_fixture(HelperState::default()).await?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    assert!(!active.finish(Duration::from_secs(10)).await?);
    Ok(())
}

fn destructive_target() -> ServerStateSnapshot {
    let mut target = snapshot();
    let concrete = target
        .target
        .as_mut()
        .unwrap_or_else(|| panic!("fixture target"));
    concrete
        .session_control
        .as_mut()
        .unwrap_or_else(|| panic!("fixture session"))
        .terminate_epoch = Some(7);
    concrete
        .home
        .as_mut()
        .unwrap_or_else(|| panic!("fixture home"))
        .reset_epoch = Some(8);
    target
}

#[tokio::test]
async fn unchanged_failures_retry_in_one_control_session_and_complete_exact_epochs()
-> Result<(), Box<dyn std::error::Error>> {
    let mut active = active_fixture(HelperState {
        terminate_failures: 2,
        home_failures: 2,
        ..HelperState::default()
    })
    .await?;
    let target = destructive_target();
    active.target(target.clone()).await?;
    // No more Server targets are sent, including after the unchanged second failure.
    loop {
        let snapshot = active.next_snapshot().await?;
        let actual = snapshot.actual.ok_or("missing actual")?;
        if actual
            .session_control
            .as_ref()
            .and_then(|s| s.completed_terminate_epoch)
            == Some(7)
            && actual.home.as_ref().and_then(|h| h.completed_reset_epoch) == Some(8)
        {
            break;
        }
    }
    {
        let state = active
            .resources
            .helper
            .lock()
            .unwrap_or_else(|e| panic!("fixture lock: {e}"));
        assert_eq!(state.termination_calls.len(), 3);
        assert!(
            state
                .termination_calls
                .iter()
                .all(|s| s.logind_session_id == "c2")
        );
        assert_eq!(state.home_calls, [8, 8, 8]);
    }
    let session_path = active
        .resources
        .directory
        .path()
        .join("session-completion.json");
    let home_path = active
        .resources
        .directory
        .path()
        .join("home-completion.json");
    let session_before = fs::metadata(&session_path)?.ino();
    let home_before = fs::metadata(&home_path)?.ino();
    // A later replay of the completed target must not rewrite either completion.
    active.target(target).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fs::metadata(session_path)?.ino(), session_before);
    assert_eq!(fs::metadata(home_path)?.ino(), home_before);
    assert!(!active.pump.is_finished());
    Ok(())
}

#[tokio::test]
async fn rejected_new_operations_do_not_schedule_destructive_retries()
-> Result<(), Box<dyn std::error::Error>> {
    let mut active = active_fixture(HelperState {
        rejected: true,
        ..HelperState::default()
    })
    .await?;
    active.target(destructive_target()).await?;
    active.next_snapshot().await?;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let state = active
        .resources
        .helper
        .lock()
        .unwrap_or_else(|e| panic!("fixture lock: {e}"));
    assert_eq!(state.termination_calls.len(), 1);
    assert_eq!(state.home_calls, [] as [u64; 0]);
    assert!(state.progress.is_none());
    assert!(
        !active
            .resources
            .directory
            .path()
            .join("home-completion.json")
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn owned_home_rejection_retries_after_repair_without_a_new_target()
-> Result<(), Box<dyn std::error::Error>> {
    use natsume_workstation_ipc::{HomeResetPhase, HomeResetProgress};

    let mut active = active_fixture(HelperState {
        rejected: true,
        progress: Some(HomeResetProgress {
            reset_epoch: 8,
            phase: HomeResetPhase::RecoveryRequired,
        }),
        ..HelperState::default()
    })
    .await?;
    let mut target = snapshot();
    target
        .target
        .as_mut()
        .ok_or("missing target")?
        .home
        .as_mut()
        .ok_or("missing Home")?
        .reset_epoch = Some(8);
    active.target(target).await?;
    active.next_snapshot().await?;
    // The same rejected mount remains observable. It must not clear the
    // retry schedule for the already-owned epoch, even without new Targets.
    timeout(Duration::from_secs(5), async {
        loop {
            let attempts = active
                .resources
                .helper
                .lock()
                .map_err(|_| "fixture lock")?
                .home_calls
                .len();
            if attempts >= 2 {
                break Ok::<_, Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    let completed = active
        .resources
        .directory
        .path()
        .join("home-completion.json");
    assert!(!completed.exists());
    {
        let mut state = active.resources.helper.lock().map_err(|_| "fixture lock")?;
        // Rejected calls did not apply a mount. This fixture's verifier
        // must still wait for a successful recovery after the repair.
        state.home_failures = state.home_calls.len();
        state.rejected = false;
    }
    // Repair only the Helper's environment; no target replay or reconnect.
    timeout(Duration::from_secs(5), async {
        loop {
            let actual = active
                .next_snapshot()
                .await?
                .actual
                .ok_or("missing actual")?;
            if actual.home.and_then(|home| home.completed_reset_epoch) == Some(8) {
                break Ok::<_, Box<dyn std::error::Error>>(());
            }
        }
    })
    .await??;
    let state = active.resources.helper.lock().map_err(|_| "fixture lock")?;
    assert!(state.home_calls.len() >= 3);
    assert!(state.home_calls.iter().all(|epoch| *epoch == 8));
    assert_eq!(state.termination_calls, []);
    assert!(completed.exists());
    assert!(!active.pump.is_finished());
    Ok(())
}

#[tokio::test]
async fn replacement_target_finishes_owned_epochs_without_retargeting()
-> Result<(), Box<dyn std::error::Error>> {
    let mut active = active_fixture(HelperState {
        terminate_failures: 2,
        home_failures: 2,
        ..HelperState::default()
    })
    .await?;
    let mut target = destructive_target();
    active.target(target.clone()).await?;
    active.next_snapshot().await?;
    let concrete = target.target.as_mut().ok_or("missing target")?;
    concrete
        .session_control
        .as_mut()
        .ok_or("missing session")?
        .terminate_epoch = None;
    concrete.home.as_mut().ok_or("missing home")?.reset_epoch = None;
    active.target(target).await?;
    timeout(Duration::from_secs(5), async {
        loop {
            let actual = active
                .next_snapshot()
                .await?
                .actual
                .ok_or("missing actual")?;
            if actual
                .session_control
                .as_ref()
                .is_some_and(|s| s.completed_terminate_epoch == Some(7))
                && actual
                    .home
                    .as_ref()
                    .is_some_and(|h| h.completed_reset_epoch == Some(8))
            {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
        }
    })
    .await??;
    let state = active
        .resources
        .helper
        .lock()
        .unwrap_or_else(|e| panic!("fixture lock: {e}"));
    assert_eq!(state.termination_calls.len(), 3);
    assert!(
        state
            .termination_calls
            .iter()
            .all(|session| session == &state.termination_calls[0])
    );
    assert_eq!(state.termination_calls[0].logind_session_id, "c2");
    assert_eq!(state.home_calls, [8, 8, 8]);
    Ok(())
}

#[tokio::test]
async fn silence_closes_transport_but_joins_owned_recovery_before_reconnect()
-> Result<(), Box<dyn std::error::Error>> {
    use natsume_workstation_ipc::{HomeResetPhase, HomeResetProgress};
    let resources = fixture(HelperState {
        progress: Some(HomeResetProgress {
            reset_epoch: 8,
            phase: HomeResetPhase::Prepared,
        }),
        ..HelperState::default()
    })
    .await?;
    let release = Arc::new(tokio::sync::Notify::new());
    let wake = Arc::clone(&release);
    let recovery = Arc::clone(&resources.snapshots);
    let local = tokio::spawn(async move {
        wake.notified().await;
        recovery.recover_local().await
    });
    let mut active = start_active(resources, Some(local)).await?;
    let mut newer = destructive_target();
    newer
        .target
        .as_mut()
        .ok_or("missing target")?
        .home
        .as_mut()
        .ok_or("missing home")?
        .reset_epoch = Some(9);
    active.target(newer).await?;
    active.resources.wait_for_plan().await?;
    tokio::time::pause();
    tokio::time::advance(HEARTBEAT_INTERVAL + Duration::from_secs(1)).await;
    tokio::time::resume();
    let heartbeat = timeout(Duration::from_secs(2), active.socket.next())
        .await
        .map_err(|_| "local recovery blocked the heartbeat")?
        .ok_or("missing heartbeat")??;
    assert!(matches!(heartbeat, WsMessage::Ping(_)));
    tokio::time::pause();
    tokio::time::advance(SERVER_SILENCE_TIMEOUT + Duration::from_secs(1)).await;
    tokio::time::resume();
    timeout(Duration::from_secs(2), async {
        while matches!(active.socket.next().await, Some(Ok(_))) {}
    })
    .await
    .map_err(|_| "local recovery blocked transport shutdown")?;
    assert!(!active.pump.is_finished(), "owned recovery must be joined");
    assert_eq!(
        active
            .resources
            .helper
            .lock()
            .map_err(|_| "fixture lock")?
            .home_calls,
        [] as [u64; 0]
    );
    release.notify_one();
    active.finish(Duration::from_secs(5)).await?;
    let state = active.resources.helper.lock().map_err(|_| "fixture lock")?;
    assert_eq!(state.home_calls, [8]);
    assert!(
        state.termination_calls.is_empty(),
        "queued Target must stay fenced"
    );
    let completion: serde_json::Value = serde_json::from_slice(&fs::read(
        active
            .resources
            .directory
            .path()
            .join("home-completion.json"),
    )?)?;
    assert_eq!(completion["completed_reset_epoch"], 8);
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "retain existing fixture call sites"
)]
fn queue_latest_plan(
    snapshots: &Arc<SnapshotReconciler>,
    current: &mut Option<CurrentPlan>,
    pending: &mut Option<PendingPlan>,
    retry: &mut RetrySchedule,
    awaiting_target: bool,
    observation_running: bool,
    target: ServerStateSnapshot,
    last_received: &mut Option<Instant>,
    next_plan: &mut u64,
) -> Result<(), SnapshotError> {
    super::queue_latest_plan(
        snapshots,
        current.as_ref(),
        pending,
        retry,
        awaiting_target,
        observation_running,
        target,
        last_received,
    )?;
    if !observation_running
        && current.is_none()
        && let Some(next) = pending.take()
    {
        *current = Some(start_plan(
            Arc::clone(snapshots),
            next,
            next_plan,
            &mut snapshots.retry_wakes(),
        ));
    }
    Ok(())
}

#[tokio::test]
async fn duplicate_target_does_not_reset_retry_even_when_awaiting_reply()
-> Result<(), Box<dyn std::error::Error>> {
    let resources = fixture(HelperState::default()).await?;
    let wire = snapshot();
    let target = ObservedTarget {
        state: Arc::new(validate_server_snapshot(wire.clone())?),
        metadata: TargetMetadata::new(wire.target.as_ref().ok_or("target")?),
    };
    let mut retry = RetrySchedule::new();
    retry.completed(target, true, false);
    let deadline = retry.deadline;
    let delay = retry.delay_ms;
    let mut queued = None;
    for _ in 0..20 {
        super::queue_latest_plan(
            &resources.snapshots,
            None,
            &mut queued,
            &mut retry,
            true,
            false,
            wire.clone(),
            &mut None,
        )?;
    }
    assert_eq!(retry.deadline, deadline);
    assert_eq!(retry.delay_ms, delay);
    assert!(queued.is_none());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn wake_shortens_only_pending_retry_without_resetting_backoff() {
    let target = ObservedTarget {
        state: Arc::new(target(ForegroundTarget::Contest)),
        metadata: crate::reconcile::observability::tests::context().target,
    };
    let mut retry = RetrySchedule::new();
    let now = Instant::now();
    retry.wake(now);
    assert!(retry.deadline.is_none());
    assert_eq!(retry.delay_ms, 1_000);
    retry.completed(target.clone(), true, false);
    let delay = retry.delay_ms;
    retry.wake(now);
    assert_eq!(retry.deadline, Some(now + Duration::from_millis(75)));
    assert_eq!(retry.delay_ms, delay);
    tokio::time::advance(Duration::from_millis(25)).await;
    retry.wake(Instant::now());
    assert_eq!(retry.deadline, Some(now + Duration::from_millis(75)));
    retry.deadline = Some(Instant::now() + Duration::from_millis(10));
    let earlier = retry.deadline;
    retry.wake(Instant::now());
    assert_eq!(retry.deadline, earlier);
    retry.completed(target, false, false);
    retry.wake(Instant::now());
    assert!(retry.deadline.is_none());
}

#[tokio::test]
async fn running_plan_hint_survives_duplicate_target_and_wakes_retry() {
    use crate::reconcile::observability::tests::{Capture, assert_text, subscriber_guard};
    let _guard = subscriber_guard();
    let capture = Capture::default();
    async {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut active = active_fixture(HelperState {
            terminate_failures: 1,
            termination_barrier: Some((Arc::clone(&entered), Arc::clone(&release))),
            ..HelperState::default()
        })
        .await
        .unwrap_or_else(|e| panic!("active fixture: {e}"));
        let target = destructive_target();
        active
            .target(target.clone())
            .await
            .unwrap_or_else(|e| panic!("target: {e}"));
        timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap_or_else(|error| panic!("plan enters termination: {error}"));
        active.resources.wake_retry();
        active
            .target(target)
            .await
            .unwrap_or_else(|e| panic!("duplicate: {e}"));
        timeout(Duration::from_secs(5), async {
            while capture.records("target received").len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|error| panic!("duplicate target not processed: {error}"));
        assert_text(
            &capture.records("target received")[1],
            "action",
            "coalesced",
        );
        release.notify_one();
        timeout(Duration::from_secs(10), async {
            loop {
                let snapshot = active
                    .next_snapshot()
                    .await
                    .unwrap_or_else(|e| panic!("snapshot: {e}"));
                if snapshot
                    .actual
                    .and_then(|a| a.session_control)
                    .and_then(|s| s.completed_terminate_epoch)
                    == Some(7)
                {
                    break;
                }
            }
        })
        .await
        .unwrap_or_else(|error| panic!("retry did not complete: {error}"));
        let state = active
            .resources
            .helper
            .lock()
            .unwrap_or_else(|error| panic!("helper state: {error}"));
        assert_eq!(state.termination_calls.len(), 2);
        assert_eq!(state.termination_calls[0], state.termination_calls[1]);
        assert_eq!(capture.records("session event advanced retry").len(), 1);
    }
    .with_subscriber(capture.subscriber())
    .await;
}

#[tokio::test]
async fn running_plan_hint_does_not_retry_a_rejected_plan() {
    use crate::reconcile::observability::tests::{Capture, assert_text, subscriber_guard};
    let _guard = subscriber_guard();
    let capture = Capture::default();
    async {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut active = active_fixture(HelperState {
            rejected: true,
            termination_barrier: Some((Arc::clone(&entered), Arc::clone(&release))),
            ..HelperState::default()
        })
        .await
        .unwrap_or_else(|e| panic!("active fixture: {e}"));
        active
            .target(destructive_target())
            .await
            .unwrap_or_else(|e| panic!("target: {e}"));
        timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap_or_else(|error| panic!("plan enters termination: {error}"));
        active.resources.wake_retry();
        release.notify_one();
        active
            .next_snapshot()
            .await
            .unwrap_or_else(|e| panic!("snapshot: {e}"));
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            active
                .resources
                .helper
                .lock()
                .unwrap_or_else(|error| panic!("helper state: {error}"))
                .termination_calls
                .len(),
            1
        );
        let plans = capture.records("reconcile completed");
        assert_eq!(plans.len(), 1, "hint must not start another plan");
        assert_text(&plans[0], "outcome", "completed");
    }
    .with_subscriber(capture.subscriber())
    .await;
}

#[tokio::test]
async fn starting_a_new_plan_discards_old_hints() {
    let resources = fixture(HelperState::default())
        .await
        .unwrap_or_else(|e| panic!("fixture: {e}"));
    let mut wakes = resources.snapshots.retry_wakes();
    resources.wake_retry();
    assert!(
        wakes
            .has_changed()
            .unwrap_or_else(|error| panic!("wake sender alive: {error}"))
    );
    let mut queued = None;
    super::queue_latest_plan(
        &resources.snapshots,
        None,
        &mut queued,
        &mut RetrySchedule::new(),
        false,
        false,
        snapshot(),
        &mut None,
    )
    .unwrap_or_else(|error| panic!("start plan: {error}"));
    let Some(pending) = queued else {
        panic!("missing plan")
    };
    let plan = start_plan(
        Arc::clone(&resources.snapshots),
        pending,
        &mut 0,
        &mut wakes,
    );
    assert!(
        !wakes
            .has_changed()
            .unwrap_or_else(|error| panic!("wake sender alive: {error}"))
    );
    plan.task
        .await
        .unwrap_or_else(|error| panic!("plan task: {error}"))
        .unwrap_or_else(|error| panic!("plan result: {error}"));
    resources.wake_retry();
    assert!(
        wakes
            .has_changed()
            .unwrap_or_else(|error| panic!("new hints remain pending: {error}"))
    );
    let next_lease = resources.snapshots.retry_wakes();
    assert!(
        !next_lease
            .has_changed()
            .unwrap_or_else(|error| panic!("new lease starts without old hints: {error}"))
    );
}

#[tokio::test(start_paused = true)]
async fn retry_delay_is_bounded_and_cleared_when_local_work_finishes() {
    let target = ObservedTarget {
        state: Arc::new(target(ForegroundTarget::Contest)),
        metadata: crate::reconcile::observability::tests::context().target,
    };
    let mut retry = RetrySchedule::new();
    for ceiling in [1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000] {
        let now = Instant::now();
        retry.completed(target.clone(), true, false);
        let delay = retry.deadline.unwrap_or_else(|| panic!("retry deadline")) - now;
        assert!(delay >= Duration::from_millis(ceiling / 2));
        assert!(delay <= Duration::from_millis(ceiling));
    }
    retry.completed(target, false, false);
    assert!(retry.deadline.is_none());
    assert_eq!(retry.delay_ms, 1_000);
}

#[tokio::test(start_paused = true)]
async fn home_progress_polling_preserves_error_backoff_and_wake_semantics() {
    let target = ObservedTarget {
        state: Arc::new(target(ForegroundTarget::Contest)),
        metadata: crate::reconcile::observability::tests::context().target,
    };
    let mut retry = RetrySchedule::new();
    for expected_ceiling in [1_000, 2_000, 4_000] {
        let now = Instant::now();
        retry.completed(target.clone(), true, false);
        let delay = retry
            .deadline
            .unwrap_or_else(|| panic!("error retry deadline"))
            - now;
        assert!(delay >= Duration::from_millis(expected_ceiling / 2));
        assert!(delay <= Duration::from_millis(expected_ceiling));
        let retained_delay = retry.delay_ms;
        for _ in 0..20 {
            let now = Instant::now();
            retry.completed(target.clone(), true, true);
            let deadline = retry
                .deadline
                .unwrap_or_else(|| panic!("progress retry deadline"));
            let delay = deadline - now;
            assert!(delay >= Duration::from_millis(500));
            assert!(delay <= Duration::from_millis(1_000));
            assert_eq!(retry.delay_ms, retained_delay);
            retry.wake(now);
            assert_eq!(retry.deadline, Some(now + Duration::from_millis(75)));
            assert_eq!(retry.delay_ms, retained_delay);
            tokio::time::advance(delay).await;
        }
    }
    retry.completed(target, false, true);
    assert!(retry.deadline.is_none());
    assert_eq!(retry.delay_ms, 1_000);
}

#[test]
fn deployment_config_reads_server_section_and_rejects_invalid_endpoints() {
    let example = include_str!("../../../../../packaging/client/config.example.toml");
    let config: ProductionConfig = toml::from_str(example)
        .unwrap_or_else(|error| panic!("deployment example must parse: {error}"));
    assert_eq!(config.server.ip.to_string(), "192.0.2.10");
    assert_eq!(config.server.port.get(), 8443);
    for invalid in [
        example.replace("192.0.2.10", "server.example"),
        example.replace("192.0.2.10", "[2001:db8::1]"),
        example.replace("port = 8443", "port = 0"),
        example.replace("port = 8443", "port = 65536"),
        example.replace("[server]", "[unrelated]"),
    ] {
        assert!(toml::from_str::<ProductionConfig>(&invalid).is_err());
    }
}

#[test]
fn control_url_uses_only_the_fixed_route_and_configured_ip_endpoint() {
    let ipv4 = toml::from_str::<CanonicalEndpoint>("ip = \"192.0.2.10\"\nport = 8443")
        .unwrap_or_else(|error| panic!("IPv4 fixture must parse: {error}"));
    assert_eq!(
        control_url(ipv4),
        "wss://192.0.2.10:8443/api/v2/device/control"
    );

    let ipv6 = toml::from_str::<CanonicalEndpoint>("ip = \"2001:db8::1\"\nport = 443")
        .unwrap_or_else(|error| panic!("IPv6 fixture must parse: {error}"));
    assert_eq!(
        control_url(ipv6),
        "wss://[2001:db8::1]:443/api/v2/device/control"
    );
}

#[test]
fn active_envelopes_are_fenced_by_the_exact_session() {
    let session_id = *Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0001).as_bytes();
    let envelope = ServerActiveEnvelope {
        session_id: session_id.to_vec(),
        body: Some(server_active_envelope::Body::ServerState(
            ServerStateSnapshot::default(),
        )),
    };
    let message = Some(Ok(tokio_tungstenite::tungstenite::Message::Binary(
        envelope.encode_to_vec().into(),
    )));
    assert!(matches!(
        decode_active(message, session_id),
        ActiveInput::Target(_)
    ));

    let stale_session = *Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0002).as_bytes();
    let message = Some(Ok(tokio_tungstenite::tungstenite::Message::Binary(
        envelope.encode_to_vec().into(),
    )));
    assert!(matches!(
        decode_active(message, stale_session),
        ActiveInput::Retry
    ));
}

#[test]
fn active_heartbeat_is_fenced_by_the_exact_session() {
    let session_id = *Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0001).as_bytes();
    let matching = Some(Ok(tokio_tungstenite::tungstenite::Message::Pong(
        session_id.to_vec().into(),
    )));
    assert!(matches!(
        decode_active(matching, session_id),
        ActiveInput::Alive
    ));

    let stale_session = *Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0002).as_bytes();
    let stale = Some(Ok(tokio_tungstenite::tungstenite::Message::Pong(
        stale_session.to_vec().into(),
    )));
    assert!(matches!(
        decode_active(stale, session_id),
        ActiveInput::Retry
    ));
}

#[test]
fn periodic_repeats_are_coalesced_before_plan_authority_changes() {
    let current = target(ForegroundTarget::Contest);
    let queued = target(ForegroundTarget::Waiting);

    assert!(target_is_redundant(
        Some(&current),
        None,
        None,
        false,
        &current,
    ));
    assert!(target_is_redundant(
        Some(&current),
        Some(&queued),
        None,
        false,
        &queued,
    ));
    assert!(target_is_redundant(
        None,
        None,
        Some(&current),
        false,
        &current,
    ));
    assert!(!target_is_redundant(
        Some(&current),
        Some(&queued),
        None,
        false,
        &current,
    ));
}

#[test]
fn changed_actual_allows_the_same_idle_target_to_run_again() {
    let previous = target(ForegroundTarget::Contest);

    assert!(!target_is_redundant(
        None,
        None,
        Some(&previous),
        true,
        &previous,
    ));
}

fn target(foreground_target: ForegroundTarget) -> ValidatedSnapshot {
    let credential_id = "01900000-0000-7000-8000-000000000001".to_owned();
    validate_server_snapshot(ServerStateSnapshot {
        incidents: None,
        waiting: None,
        intent: Some(ServerIntentState {
            gateway_credential: Some(GatewayCredentialIntent {
                credential_id: credential_id.clone(),
            }),
            binding: Some(BindingNegotiationIntent {
                negotiation_id: "01900000-0000-7000-8000-000000000002".to_owned(),
                evaluation: None,
            }),
        }),
        target: Some(ConcreteTargetState {
            gateway: Some(GatewayTarget {
                credential_id,
                certificate: None,
            }),
            binding_access: Some(BindingAccessTarget { bound: None }),
            runtime_config: Some(RuntimeConfigTarget {
                domjudge_origin: "https://judge.example".to_owned(),
            }),
            session_control: Some(SessionControlTarget {
                foreground_target: foreground_target.into(),
                terminate_epoch: None,
            }),
            home: Some(HomeTarget { reset_epoch: None }),
            power: Some(
                natsume_workstation_protocol::generated::PowerControlTarget {
                    shutdown_epoch: None,
                    expires_at_unix_ms: None,
                },
            ),
        }),
    })
    .unwrap_or_else(|error| panic!("test target must validate: {error}"))
}

#[tokio::test(start_paused = true)]
async fn heartbeat_interval_has_no_immediate_tick() {
    let mut interval = heartbeat_interval();
    assert!(
        tokio::time::timeout(
            HEARTBEAT_INTERVAL.saturating_sub(Duration::from_millis(1)),
            interval.tick(),
        )
        .await
        .is_err()
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    interval.tick().await;
}
