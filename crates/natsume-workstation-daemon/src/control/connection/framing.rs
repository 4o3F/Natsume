use futures_util::SinkExt as _;
use natsume_workstation_protocol::generated::{
    ClientActiveEnvelope, ClientStateSnapshot, ServerActiveEnvelope, ServerStateSnapshot,
    client_active_envelope, server_active_envelope,
};
use prost::Message as _;
use tokio::time::{Instant, Interval, MissedTickBehavior, timeout};

use crate::reconcile::observability::SnapshotSource;

use super::{HEARTBEAT_INTERVAL, MAX_MESSAGE_BYTES, SEND_TIMEOUT, Socket};

pub(super) async fn send_changed_snapshot(
    socket: &mut Socket,
    session_id: [u8; 16],
    last_sent: &mut Option<ClientStateSnapshot>,
    snapshot: ClientStateSnapshot,
    source: SnapshotSource<'_>,
) -> Result<bool, ()> {
    if last_sent.as_ref() == Some(&snapshot) {
        return Ok(false);
    }
    if !send_snapshot(socket, session_id, &snapshot).await {
        return Err(());
    }
    source.trace_sent(&snapshot);
    *last_sent = Some(snapshot);
    Ok(true)
}

pub(in crate::control) fn heartbeat_interval() -> Interval {
    let mut interval =
        tokio::time::interval_at(Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    interval
}

pub(super) enum ActiveInput {
    Target(Box<ServerStateSnapshot>),
    Alive,
    Retry,
}

pub(super) fn decode_active(
    message: Option<
        Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>,
    >,
    session_id: [u8; 16],
) -> ActiveInput {
    let Some(Ok(message)) = message else {
        return ActiveInput::Retry;
    };
    if let tokio_tungstenite::tungstenite::Message::Pong(payload) = &message {
        return if payload.as_ref() == session_id.as_slice() {
            ActiveInput::Alive
        } else {
            ActiveInput::Retry
        };
    }
    let tokio_tungstenite::tungstenite::Message::Binary(bytes) = message else {
        return ActiveInput::Retry;
    };
    if bytes.len() > MAX_MESSAGE_BYTES {
        return ActiveInput::Retry;
    }
    let Ok(envelope) = ServerActiveEnvelope::decode(bytes) else {
        return ActiveInput::Retry;
    };
    if envelope.session_id.as_slice() != session_id {
        return ActiveInput::Retry;
    }
    match envelope.body {
        Some(server_active_envelope::Body::ServerState(target)) => {
            ActiveInput::Target(Box::new(target))
        }
        None => ActiveInput::Retry,
    }
}

pub(super) async fn send_heartbeat(socket: &mut Socket, session_id: [u8; 16]) -> bool {
    matches!(
        timeout(
            SEND_TIMEOUT,
            socket.send(tokio_tungstenite::tungstenite::Message::Ping(
                session_id.to_vec().into(),
            )),
        )
        .await,
        Ok(Ok(()))
    )
}

pub(super) async fn send_snapshot(
    socket: &mut Socket,
    session_id: [u8; 16],
    snapshot: &ClientStateSnapshot,
) -> bool {
    let envelope = ClientActiveEnvelope {
        session_id: session_id.to_vec(),
        body: Some(client_active_envelope::Body::ClientState(snapshot.clone())),
    };
    let bytes = envelope.encode_to_vec();
    bytes.len() <= MAX_MESSAGE_BYTES
        && matches!(
            timeout(
                SEND_TIMEOUT,
                socket.send(tokio_tungstenite::tungstenite::Message::Binary(
                    bytes.into(),
                )),
            )
            .await,
            Ok(Ok(()))
        )
}
