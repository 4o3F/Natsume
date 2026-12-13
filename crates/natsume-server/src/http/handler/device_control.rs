use crate::http::Routes;

use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, State, ws::WebSocketUpgrade},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use natsume_workstation_protocol::CONTROL_SUBPROTOCOL;

use crate::device_control::{DeviceControl, MAX_MESSAGE_BYTES, serve_connection};
use crate::tls::PeerAddress;

use super::super::error::ApiError;

/// Registers the production Device Control WebSocket endpoint.
pub(crate) fn public_routes() -> Routes<Arc<DeviceControl>> {
    vec![("/device/control", get(upgrade))]
}

/// Accepts only an exact request for the Device Control subprotocol and applies the
/// same message-size bound used by protobuf decoding.
///
/// Protocol mismatch is rejected before upgrade. After upgrade, connection lifetime
/// and all close-on-failure semantics belong to [`serve_connection`].
async fn upgrade(
    State(state): State<Arc<DeviceControl>>,
    ConnectInfo(PeerAddress(peer_ip)): ConnectInfo<PeerAddress>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let valid_protocol = {
        let mut protocols = upgrade.requested_protocols();
        protocols
            .next()
            .is_some_and(|value| value == CONTROL_SUBPROTOCOL)
            && protocols.next().is_none()
    };
    if !valid_protocol {
        tracing::warn!(
            expected = CONTROL_SUBPROTOCOL,
            "Incompatible Device control protocol"
        );
        state.reject_admission(
            crate::journal::event::types::AdmissionStage::ProtocolVersion,
            peer_ip,
            None,
        );
        return (
            StatusCode::BAD_REQUEST,
            format!("incompatible_device_control_protocol: expected {CONTROL_SUBPROTOCOL}"),
        )
            .into_response();
    }
    let control = Arc::clone(&state);
    let permit = match control.try_reserve_handshake() {
        Ok(permit) => permit,
        Err(crate::device_control::AdmissionUnavailable::ServerStopping) => {
            control.reject_admission(
                crate::journal::event::types::AdmissionStage::ServerStopping,
                peer_ip,
                None,
            );
            return ApiError::unavailable("server_stopping").into_response();
        }
        Err(crate::device_control::AdmissionUnavailable::Capacity { .. }) => {
            control.reject_admission(
                crate::journal::event::types::AdmissionStage::Capacity,
                peer_ip,
                None,
            );
            return ApiError::unavailable("device_handshake_capacity_exhausted").into_response();
        }
    };
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .protocols([CONTROL_SUBPROTOCOL])
        .on_upgrade(move |socket| serve_connection(socket, control, permit, peer_ip))
}
