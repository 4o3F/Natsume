//! Opt-in loopback TLS/WSS load probe with synthetic authorities and a temporary DB.
use crate::journal::JournalContext;
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Mutex,
    time::Instant,
};

use axum::serve::Listener as _;
use sha2::{Digest as _, Sha256};
use tokio::{sync::watch, task::JoinSet};
use tokio_tungstenite::{Connector, client_async_tls_with_config};

use super::*;
use crate::{
    component::target_submission::{
        TargetAction, TargetScope, TargetSubmissionComponent, TargetSubmissionRequest,
    },
    tls::{PeerAddress, TlsListener, tests::TestIdentity},
};

type ProbeResult<T = ()> = Result<T, crate::test_error::TestError>;

async fn submit_proof(
    address: SocketAddr,
    config: Arc<rustls::ClientConfig>,
    key: &ControlSigningKey,
    hardware: String,
    purpose: client_proof::Purpose,
) -> ProbeResult<TestSocket> {
    let mut request = format!("wss://{address}{CONTROL_ROUTE}").into_client_request()?;
    request
        .headers_mut()
        .insert("sec-websocket-protocol", CONTROL_SUBPROTOCOL.parse()?);
    let stream = TcpStream::connect(address).await?;
    stream.set_nodelay(true)?;
    let (mut socket, response) =
        client_async_tls_with_config(request, stream, None, Some(Connector::Rustls(config)))
            .await?;
    assert_eq!(response.status(), 101);
    let MaybeTlsStream::Rustls(tls) = socket.get_ref() else {
        panic!("control probe requires TLS");
    };
    assert_eq!(
        tls.get_ref()
            .1
            .negotiated_key_exchange_group()
            .map(rustls::crypto::SupportedKxGroup::name),
        Some(rustls::NamedGroup::X25519MLKEM768)
    );
    let Some(server_handshake_envelope::Body::ServerChallenge(challenge)) =
        receive_handshake(&mut socket).await.body
    else {
        return Err(crate::test_error::TestError::missing("missing challenge"));
    };
    let proof = key
        .sign_client_proof(
            &challenge,
            ClientProof {
                client_ip: None,
                daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
                agent_version: env!("CARGO_PKG_VERSION").to_owned(),
                machine_hardware_id: hardware,
                signature: Vec::new(),
                purpose: Some(purpose),
            },
        )
        .unwrap_or_else(|error| panic!("sign proof: {error}"));
    send_handshake(
        &mut socket,
        ClientHandshakeEnvelope {
            body: Some(client_handshake_envelope::Body::ClientProof(proof)),
        },
    )
    .await;
    Ok(socket)
}

async fn enroll_device(
    address: SocketAddr,
    config: Arc<rustls::ClientConfig>,
    key: &ControlSigningKey,
    hardware: String,
) -> ProbeResult<DeviceId> {
    let purpose = client_proof::Purpose::Enrollment(EnrollmentAttempt {
        candidate_public_key: key.public_key().to_vec(),
        evidence_quality: EnrollmentEvidenceQuality::Strong.into(),
    });
    let mut socket = submit_proof(address, config, key, hardware, purpose).await?;
    assert!(matches!(
        receive_handshake(&mut socket).await.body,
        Some(server_handshake_envelope::Body::EnrollmentReviewStatus(_))
    ));
    let (device_id, _) = finish_enrollment(&mut socket).await;
    socket.close(None).await?;
    Ok(device_id)
}

async fn resume_socket(
    address: SocketAddr,
    config: Arc<rustls::ClientConfig>,
    key: &ControlSigningKey,
    hardware: String,
) -> ProbeResult<(TestSocket, Vec<u8>)> {
    let mut socket = submit_proof(
        address,
        config,
        key,
        hardware,
        client_proof::Purpose::Resume(natsume_workstation_protocol::generated::ResumeSession {}),
    )
    .await?;
    let Some(server_handshake_envelope::Body::SessionReady(ready)) =
        receive_handshake(&mut socket).await.body
    else {
        return Err(crate::test_error::TestError::missing(
            "resume was not activated",
        ));
    };
    socket
        .send(ClientMessage::Binary(
            ClientActiveEnvelope {
                session_id: ready.session_id.clone(),
                body: Some(client_active_envelope::Body::ClientState(valid_snapshot())),
            }
            .encode_to_vec()
            .into(),
        ))
        .await?;
    assert_complete_target(ServerActiveEnvelope::decode(
        receive_binary(&mut socket).await.as_slice(),
    )?);
    Ok((socket, ready.session_id))
}

async fn keep_alive(
    mut socket: TestSocket,
    session: Vec<u8>,
    mut stop: watch::Receiver<bool>,
    samples: Arc<Mutex<Vec<Duration>>>,
) -> ProbeResult {
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    let mut outstanding: Option<Instant> = None;
    loop {
        tokio::select! {
            _ = stop.changed() => { socket.close(None).await?; return Ok(()); }
            _ = interval.tick() => {
                if let Some(started) = outstanding {
                    if started.elapsed() > Duration::from_secs(5) { return Err(crate::test_error::TestError::missing("heartbeat exceeded existing five-second test bound")); }
                } else {
                    let started = Instant::now();
                    socket.send(ClientMessage::Ping(session.clone().into())).await?;
                    outstanding = Some(started);
                }
            }
            message = socket.next() => match message {
                Some(Ok(ClientMessage::Pong(payload))) if payload.as_ref() == session => {
                    if let Some(started) = outstanding.take() {
                        samples.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(started.elapsed());
                    }
                }
                Some(Ok(ClientMessage::Binary(_))) => {},
                Some(Ok(ClientMessage::Ping(payload))) => socket.send(ClientMessage::Pong(payload)).await?,
                _ => return Err(crate::test_error::TestError::missing("live control connection")),
            }
        }
    }
}

fn report(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    if !samples.is_empty() {
        tracing::info!(
            "{label}: samples={}, p50={:?}, p95={:?}, max={:?}",
            samples.len(),
            samples[(samples.len() - 1) / 2],
            samples[(samples.len() * 95).div_ceil(100) - 1],
            samples[samples.len() - 1]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "600 loopback TLS/WSS clients; NATSUME_RESOURCE_WORKBOOK selects synthetic XLSX; not production acceptance"]
async fn measure_import_and_target_burst_with_six_hundred_tls_control_connections() -> ProbeResult {
    let _subscriber =
        tracing::subscriber::set_default(tracing_subscriber::fmt().with_test_writer().finish());
    timeout(Duration::from_mins(2), run_mixed_probe()).await?
}

async fn run_mixed_probe() -> ProbeResult {
    let fixture = Fixture::new().await;
    let identity =
        TestIdentity::new(Ipv4Addr::LOCALHOST).map_err(crate::test_error::TestError::from)?;
    let listener = TlsListener::bind(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        identity.certificate_path(),
        identity.private_key_path(),
    )
    .await?;
    let address = listener.local_addr()?;
    let application = fixture.application.clone();
    let (shutdown, receiver) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            application.into_make_service_with_connect_info::<PeerAddress>(),
        )
        .with_graceful_shutdown(async {
            let _ = receiver.await;
        })
        .await
    });
    let mut roots = rustls::RootCertStore::empty();
    roots.add(identity.ca_certificate().clone())?;
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let control = fixture.runtime.device_control();
    control.provisioning.open_window();
    let (stop, stopped) = watch::channel(false);
    let heartbeat_samples = Arc::new(Mutex::new(Vec::new()));
    let mut clients = JoinSet::new();
    let mut ids = Vec::new();
    let mut enrollment_samples = Vec::new();
    let mut resume_samples = Vec::new();
    for index in 0_usize..600 {
        let key = ControlSigningKey::from_seed(&Sha256::digest(index.to_le_bytes()).into())
            .unwrap_or_else(|error| panic!("test key: {error}"));
        let hardware = Uuid::new_v5(&Uuid::NAMESPACE_OID, &index.to_le_bytes()).to_string();
        let mut client = config.clone();
        client.resumption = rustls::client::Resumption::in_memory_sessions(1);
        let client = Arc::new(client);
        let started = Instant::now();
        let id = enroll_device(address, Arc::clone(&client), &key, hardware.clone()).await?;
        enrollment_samples.push(started.elapsed());
        let started = Instant::now();
        let (socket, session) = resume_socket(address, client, &key, hardware).await?;
        resume_samples.push(started.elapsed());
        ids.push(id);
        clients.spawn(keep_alive(
            socket,
            session,
            stopped.clone(),
            Arc::clone(&heartbeat_samples),
        ));
    }
    assert_eq!(control.active_device_ids().await.len(), 600);
    control.provisioning.close_window();
    tracing::info!("600 TLS 1.3 / authenticated WSS connections active");
    report(
        "TCP connect through automatic enrollment and close",
        &mut enrollment_samples,
    );
    report("TCP connect to first Resume target", &mut resume_samples);
    exercise_mixed_load(&fixture, &ids, &heartbeat_samples).await?;
    assert_eq!(control.active_device_ids().await.len(), 600);
    assert!(
        clients.try_join_next().is_none(),
        "control client failed during load"
    );
    stop.send(true)?;
    while let Some(result) = clients.join_next().await {
        result??;
    }
    report(
        "WSS ping/pong round trip",
        &mut heartbeat_samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for line in fs::read_to_string("/proc/self/status")?
        .lines()
        .filter(|line| line.starts_with("VmRSS:") || line.starts_with("VmHWM:"))
    {
        tracing::info!("{line}");
    }
    let _ = shutdown.send(());
    timeout(Duration::from_secs(10), server).await???;
    Ok(())
}

async fn observe_status(
    fixture: &Fixture,
    device: DeviceId,
    count: usize,
    spacing: Duration,
) -> ProbeResult<Vec<Duration>> {
    let mut samples = Vec::new();
    for _ in 0..count {
        let started = Instant::now();
        assert!(
            fixture
                .runtime
                .device_control()
                .read_device_status(device)
                .await
                .map_err(crate::test_error::TestError::from)?
                .is_some()
        );
        samples.push(started.elapsed());
        if !spacing.is_zero() {
            tokio::time::sleep(spacing).await;
        }
    }
    Ok(samples)
}

async fn exercise_mixed_load(
    fixture: &Fixture,
    ids: &[DeviceId],
    heartbeat_samples: &Mutex<Vec<Duration>>,
) -> ProbeResult {
    let mut baseline = observe_status(fixture, ids[0], 10, Duration::ZERO).await?;
    report("single-device status before mixed load", &mut baseline);
    heartbeat_samples
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    let bytes = fs::read(std::env::var("NATSUME_RESOURCE_WORKBOOK")?)?;
    let importing = async {
        let started = Instant::now();
        let preview = fixture
            .import
            .component()
            .try_begin()?
            .create_candidate(&bytes)
            .await?;
        let change = fixture
            .import
            .component()
            .try_begin()?
            .commit(
                preview.candidate_id(),
                preview.preview_token_bytes(),
                &bytes,
            )
            .await?;
        fixture.runtime.device_control().publish(change).await;
        tracing::info!("preview + commit: {:?}", started.elapsed());
        Ok::<_, crate::test_error::TestError>(())
    };
    let target_submission =
        TargetSubmissionComponent::new(fixture.database.clone(), fixture.journal.clone());
    let submitting = async {
        let mut jobs = Vec::new();
        for _ in 0..10 {
            jobs.push(async {
                let started = Instant::now();
                let outcome = target_submission
                    .submit(
                        Uuid::now_v7(),
                        TargetSubmissionRequest {
                            operation_id: Uuid::now_v7(),
                            scope: TargetScope::AllEnabled,
                            action: TargetAction::ResetHome,
                        },
                        JournalContext::default(),
                    )
                    .await?;
                assert_eq!(outcome.result.results.len(), 600);
                assert!(
                    outcome
                        .result
                        .results
                        .iter()
                        .all(|row| row.rejection.is_none())
                );
                fixture
                    .runtime
                    .device_control()
                    .publish(outcome.change)
                    .await;
                Ok::<_, crate::test_error::TestError>(started.elapsed())
            });
        }
        let mut samples = futures_util::future::try_join_all(jobs).await?;
        report("ten simultaneous 600-device submissions", &mut samples);
        Ok::<_, crate::test_error::TestError>(())
    };
    let (finished, completed) = watch::channel(false);
    let operations = async {
        tokio::try_join!(importing, submitting)?;
        finished.send(true)?;
        Ok::<_, crate::test_error::TestError>(())
    };
    let observing = async {
        let mut samples = Vec::new();
        // Do not cancel an in-flight query when work finishes: its complete
        // latency must be recorded, including a wait behind the final commit.
        while !*completed.borrow() {
            samples.extend(observe_status(fixture, ids[0], 1, Duration::from_millis(100)).await?);
        }
        report("single-device status during import/burst", &mut samples);
        Ok::<_, crate::test_error::TestError>(())
    };
    tokio::try_join!(operations, observing)?;
    Ok(())
}
