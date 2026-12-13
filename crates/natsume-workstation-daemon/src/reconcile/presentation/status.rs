//! The contest desktop can only read this public projection, never the Agent snapshot.
use std::{collections::HashSet, sync::Arc, time::Duration};

use natsume_workstation_ipc::{
    SYSTEM_STATUS_PATH, StatusIncident, StatusUpdate, SystemStatus, WaitingAnnouncement,
};
use natsume_workstation_protocol::{generated::IncidentBoard, incident};
use tokio::time::Instant;
use zbus::object_server::SignalEmitter;

use super::{Presentation, SnapshotError};
use crate::canonical_uuid_v7;

const RESOLUTION_MS: i64 = 180_000;

pub(super) struct Board {
    pub(super) revision: i64,
    value: SystemStatus,
    expiry: Option<Instant>,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            revision: 0,
            value: SystemStatus {
                online: false,
                status: "unavailable".into(),
                incidents: Vec::new(),
            },
            expiry: None,
        }
    }
}

impl Board {
    pub(super) fn disconnect(&mut self) -> bool {
        if !self.value.online {
            return false;
        }
        self.revision = 0;
        self.value.online = false;
        self.value.status = "unavailable".into();
        self.expiry = None;
        true
    }

    pub(super) fn replace(&mut self, wire: Option<IncidentBoard>) -> bool {
        let Some(wire) = wire else {
            return self.disconnect();
        };
        let Some(next) = Self::parse(wire) else {
            tracing::warn!("Invalid incident board, marking system status unavailable");
            return self.disconnect();
        };
        // Repeated snapshots must not extend the recovery timer.
        if self.value == next.value
            || (self.value.status == "operational"
                && self.revision == next.revision
                && next.expiry.is_some())
        {
            return false;
        }
        *self = next;
        true
    }

    fn parse(wire: IncidentBoard) -> Option<Self> {
        if !(1..=incident::MAX_SAFE_INTEGER).contains(&wire.server_time_ms)
            || !(0..=incident::MAX_SAFE_INTEGER).contains(&wire.revision)
            || wire.incidents.len() > incident::MAX_ACTIVE + incident::MAX_RESOLVED
        {
            return None;
        }
        let mut incidents = Vec::with_capacity(wire.incidents.len());
        let mut ids = HashSet::new();
        let mut revisions = HashSet::new();
        let mut latest = 0;
        let mut active = 0;
        let mut resolved = 0;
        let mut priority = 0;
        let mut latest_resolution = None;
        for item in wire.incidents {
            if !ids.insert(canonical_uuid_v7(&item.incident_id)?)
                || !incident::valid_text(&item.title, incident::TITLE_BYTES)
                || item.updates.len() > incident::MAX_UPDATES
            {
                return None;
            }
            let first = item.updates.first()?;
            latest = latest.max(first.revision);
            if first.status == "resolved" {
                resolved += 1;
                if latest_resolution.is_none_or(|(rev, _)| first.revision > rev) {
                    latest_resolution = Some((first.revision, first.created_at_unix_ms));
                }
            } else {
                active += 1;
                priority = priority.max(match first.status.as_str() {
                    "identified" => 3,
                    "investigating" => 2,
                    "monitoring" => 1,
                    _ => return None,
                });
            }
            let mut updates = Vec::with_capacity(item.updates.len());
            let mut previous = wire.revision + 1;
            for update in item.updates {
                if !(1..previous).contains(&update.revision)
                    || !revisions.insert(update.revision)
                    || !(1..=incident::MAX_SAFE_INTEGER).contains(&update.created_at_unix_ms)
                    || !incident::valid_text(&update.message, incident::MESSAGE_BYTES)
                    || !updates.is_empty()
                        && !matches!(
                            update.status.as_str(),
                            "investigating" | "identified" | "monitoring"
                        )
                {
                    return None;
                }
                previous = update.revision;
                updates.push(StatusUpdate {
                    revision: update.revision,
                    status: update.status,
                    message: update.message,
                    created_at_unix_ms: update.created_at_unix_ms,
                });
            }
            incidents.push(StatusIncident {
                incident_id: item.incident_id,
                title: item.title,
                updates,
            });
        }
        if latest != wire.revision
            || active > incident::MAX_ACTIVE
            || resolved > incident::MAX_RESOLVED
        {
            return None;
        }
        let expiry = latest_resolution
            .filter(|_| active == 0)
            .and_then(|(_, timestamp)| {
                let remaining = RESOLUTION_MS - (wire.server_time_ms - timestamp).max(0);
                (remaining > 0)
                    .then(|| Instant::now() + Duration::from_millis(remaining.unsigned_abs()))
            });
        let status = match priority {
            3 => "identified",
            2 => "investigating",
            1 => "monitoring",
            _ if expiry.is_some() => "resolved",
            _ => "operational",
        };
        Some(Self {
            revision: wire.revision,
            value: SystemStatus {
                online: true,
                status: status.into(),
                incidents,
            },
            expiry,
        })
    }

    pub(super) fn visible_on_waiting(&self) -> bool {
        self.value.online && self.value.status != "operational"
    }

    /// Only current text goes into Waiting. Keep the original announcement intact.
    pub(super) fn waiting(&self, notice: &mut Option<WaitingAnnouncement>, epoch: &mut i64) {
        if !self.visible_on_waiting() {
            return;
        }
        let mut incidents = Vec::new();
        let mut newest = 0;
        for item in &self.value.incidents {
            let Some(update) = item.updates.first() else {
                continue;
            };
            if update.status == "resolved"
                && (self.expiry.is_none() || update.revision != self.revision)
            {
                continue;
            }
            if update.revision > newest {
                newest = update.revision;
                *epoch = update.created_at_unix_ms;
            }
            incidents.push(StatusIncident {
                incident_id: item.incident_id.clone(),
                title: item.title.clone(),
                updates: vec![update.clone()],
            });
        }
        if !incidents.is_empty() {
            *notice = Some(WaitingAnnouncement {
                contest_name: notice
                    .take()
                    .map(|value| value.contest_name)
                    .unwrap_or_default(),
                announcement_zh: String::new(),
                announcement_en: String::new(),
                incidents,
            });
        }
    }
}

struct StatusService(Arc<Presentation>);

#[zbus::interface(name = "org.natsume.SystemStatus1")]
impl StatusService {
    #[zbus(signal)]
    async fn status_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    // A one-element tuple keeps the status structure intact as a single D-Bus result.
    fn get_status(&self) -> zbus::fdo::Result<(SystemStatus,)> {
        let state = self
            .0
            .state
            .lock()
            .map_err(|_| zbus::fdo::Error::Failed("Status unavailable".into()))?;
        Ok((state.board.value.clone(),))
    }
}

impl Presentation {
    pub(in crate::reconcile) async fn serve_status(
        self: &Arc<Self>,
        connection: &zbus::Connection,
    ) -> Result<(), SnapshotError> {
        let mut changes = self.status_changed.subscribe();
        let emitter = SignalEmitter::new(connection, SYSTEM_STATUS_PATH)
            .map_err(|_| SnapshotError::LocalControl)?;
        connection
            .object_server()
            .at(SYSTEM_STATUS_PATH, StatusService(Arc::clone(self)))
            .await
            .map_err(|_| SnapshotError::LocalControl)?;
        let presentation = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let expiry = match presentation.state.lock() {
                    Ok(state) => state.board.expiry,
                    Err(_) => break,
                };
                tokio::select! {
                    () = emitter.connection().closed() => break,
                    result = changes.changed() => {
                        if result.is_err() { break; }
                    }
                    () = async {
                        match expiry {
                            Some(deadline) => tokio::time::sleep_until(deadline).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        match presentation.expire_resolution() {
                            Ok(true) => {}
                            Ok(false) => continue,
                            Err(error) => {
                                tracing::error!(%error, "Incident recovery display failed");
                                break;
                            }
                        }
                    }
                }
                if StatusService::status_changed(&emitter).await.is_err() {
                    tracing::warn!("System status notification failed");
                }
            }
        });
        Ok(())
    }

    fn expire_resolution(&self) -> Result<bool, SnapshotError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| SnapshotError::PresentationCache)?;
        if state
            .board
            .expiry
            .is_none_or(|deadline| deadline > Instant::now())
        {
            return Ok(false);
        }
        state.board.expiry = None;
        state.board.value.status = "operational".into();
        self.publish_display(&state, false)?;
        Ok(true)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use natsume_workstation_protocol::generated::{Incident, IncidentUpdate};
    const NOW: i64 = 1_750_000_000_000;

    fn entry(revision: i64, status: &str) -> Incident {
        Incident {
            incident_id: uuid::Uuid::now_v7().to_string(),
            title: "Judging System".into(),
            updates: vec![IncidentUpdate {
                revision,
                status: status.into(),
                message: "Please wait.".into(),
                created_at_unix_ms: NOW,
            }],
        }
    }

    pub(in crate::reconcile::presentation) fn snapshot(states: &[&str]) -> IncidentBoard {
        let mut wire = IncidentBoard {
            server_time_ms: NOW,
            ..IncidentBoard::default()
        };
        for state in states {
            wire.revision += 1;
            wire.incidents.insert(0, entry(wire.revision, state));
        }
        wire
    }

    #[test]
    fn only_a_valid_online_board_can_be_green() {
        let mut board = Board::default();
        assert_eq!(board.value.status, "unavailable");
        for (states, expected) in [
            (vec![], "operational"),
            (vec!["resolved"], "resolved"),
            (vec!["monitoring", "resolved"], "monitoring"),
            (vec!["investigating", "monitoring"], "investigating"),
            (
                vec!["identified", "investigating", "monitoring"],
                "identified",
            ),
        ] {
            let wire = snapshot(&states);
            assert!(board.replace(Some(wire.clone())));
            assert_eq!(board.value.status, expected);
            assert!(!board.replace(Some(wire)));
            assert!(board.value.online);
        }
        let mut epoch = 0;
        let mut notice = None;
        board.waiting(&mut notice, &mut epoch);
        assert_eq!(epoch, NOW);
        assert_eq!(notice.map(|value| value.incidents.len()), Some(3));
        assert!(board.replace(None));
        assert_eq!(board.value.status, "unavailable");
        assert_eq!(board.value.incidents.len(), 3);
        assert_eq!(board.revision, 0);
        assert!(!board.value.online);
    }

    #[test]
    fn malformed_boards_do_not_generate_receipts() {
        let valid = snapshot(&["identified"]);
        let mut empty = valid.clone();
        empty.incidents[0].updates.clear();
        let mut invalid_text = valid.clone();
        invalid_text.incidents[0].updates[0].message = "x".repeat(incident::MESSAGE_BYTES + 1);
        let mut stale = valid.clone();
        stale.revision += 1;
        let mut repeated = valid.clone();
        repeated.incidents.push(valid.incidents[0].clone());
        let mut reopened = valid.clone();
        reopened.incidents[0].updates[0].revision = 2;
        reopened.revision = 2;
        reopened.incidents[0]
            .updates
            .extend(entry(1, "resolved").updates);
        for invalid in [
            empty,
            invalid_text,
            stale,
            repeated,
            reopened,
            snapshot(&["unknown"]),
            snapshot(&["monitoring"; incident::MAX_ACTIVE + 1]),
            snapshot(&["resolved"; incident::MAX_RESOLVED + 1]),
        ] {
            let mut board = Board::default();
            assert!(board.replace(Some(valid.clone())));
            assert!(board.replace(Some(invalid)));
            assert!(!board.value.online);
            assert_eq!(board.revision, 0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_uses_only_the_unexpired_part_of_the_resolution() {
        let mut board = Board::default();
        let mut wire = snapshot(&["resolved", "resolved"]);
        wire.server_time_ms += RESOLUTION_MS - 2_000;
        assert!(board.replace(Some(wire.clone())));
        let expiry = Instant::now() + Duration::from_secs(2);
        assert_eq!(board.expiry, Some(expiry));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!board.replace(Some(wire.clone())));
        assert_eq!(board.expiry, Some(expiry));
        let mut notice = None;
        let mut epoch = 0;
        board.waiting(&mut notice, &mut epoch);
        assert_eq!(notice.map(|value| value.incidents.len()), Some(1));
        let old = wire.clone();
        assert!(board.disconnect());
        wire.server_time_ms += 2_000;
        assert!(board.replace(Some(wire)));
        assert_eq!(board.value.status, "operational");
        assert!(!board.replace(Some(old)));
        assert!(board.expiry.is_none());
        assert_eq!(board.value.incidents.len(), 2);
    }
}
