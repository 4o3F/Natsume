//! Workstation report from retained observations and durable business receipts.

use super::{JournalQuery, QueryError, dto::JournalHealth};
use crate::{
    db::{Database, PersistenceError, TransactionError},
    journal::{
        event::{
            Event,
            types::{ActualResource, ActualState, Category},
        },
        read::{JournalRecord, ReadRequest},
    },
};
use serde::Serialize;
use std::collections::BTreeMap;
mod db;

#[derive(Clone)]
pub(crate) struct WorkstationReportQuery {
    pub(crate) journal: JournalQuery,
    pub(crate) database: Database,
}

#[derive(Debug, Serialize, specta::Type)]
pub(crate) struct WorkstationReport {
    #[specta(type = specta_typescript::Number)]
    pub(crate) from: i64,
    #[specta(type = specta_typescript::Number)]
    pub(crate) to: i64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub(crate) observed_from: Option<i64>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub(crate) observed_to: Option<i64>,
    pub(crate) journal: JournalHealth,
    pub(crate) missing: Vec<String>,
    pub(crate) devices: Vec<DeviceReport>,
    pub(crate) replacements: Vec<ReplacementReport>,
    pub(crate) batches: Vec<BatchReport>,
    #[specta(type = specta_typescript::Number)]
    pub(crate) replacements_without_timestamp: i64,
}

#[derive(Debug, Default, Serialize, specta::Type)]
pub(crate) struct DeviceReport {
    pub(crate) device_id: String,
    pub(crate) observed: bool,
    pub(crate) disconnections: u32,
    pub(crate) home_reset_started: u32,
    pub(crate) home_reset_confirmed: u32,
    pub(crate) home_reset_failed: u32,
}

#[derive(Debug, Serialize, specta::Type)]
pub(crate) struct ReplacementReport {
    pub(crate) original_device_id: String,
    pub(crate) replacement_device_id: String,
    #[specta(type = specta_typescript::Number)]
    pub(crate) replaced_at_unix_ms: i64,
}

#[derive(Debug, Serialize, specta::Type)]
pub(crate) struct BatchReport {
    pub(crate) operation_id: String,
    pub(crate) action: String,
    #[specta(type = specta_typescript::Number)]
    pub(crate) submitted_at_unix_ms: i64,
    /// Completion time is absent because no durable completion timestamp is recorded.
    #[specta(type = Option<specta_typescript::Number>)]
    pub(crate) completed_at_unix_ms: Option<i64>,
}

#[derive(Debug, snafu::Snafu)]
pub(crate) enum ReportError {
    #[snafu(context(false), display("workstation report journal read failed"))]
    Journal { source: QueryError },
    #[snafu(context(false), display("workstation report business read failed"))]
    Persistence { source: PersistenceError },
}

impl WorkstationReportQuery {
    pub(crate) async fn report(
        &self,
        from: i64,
        to: i64,
    ) -> Result<WorkstationReport, ReportError> {
        if from > to {
            return Err(QueryError::Invalid.into());
        }
        let bounds = self
            .journal
            .reader
            .bounds()
            .await
            .map_err(QueryError::from)?;
        let (ids, replacements, replacements_without_timestamp, batches) = self
            .database
            .read(move |tx| db::read(tx, from, to))
            .await
            .map_err(TransactionError::into_error)?;
        let mut devices: BTreeMap<String, DeviceReport> = ids
            .into_iter()
            .map(|id| {
                (
                    id.clone(),
                    DeviceReport {
                        device_id: id,
                        ..DeviceReport::default()
                    },
                )
            })
            .collect();
        let mut request = ReadRequest {
            high_water: bounds.high_water,
            ..ReadRequest::default()
        };
        request.filter.categories.push(Category::Device);
        request.filter.from = Some(from);
        request.filter.to = Some(to);
        let mut observed_from = None;
        let mut observed_to = None;
        let mut unreadable = false;
        loop {
            let page = self.journal.scan_page(&mut request).await?;
            for record in page.records {
                match record {
                    JournalRecord::Unreadable { .. } => unreadable = true,
                    JournalRecord::Readable { header, details } => {
                        let at = header.occurred_at_ms;
                        observed_from = Some(observed_from.map_or(at, |old: i64| old.min(at)));
                        observed_to = Some(observed_to.map_or(at, |old: i64| old.max(at)));
                        if let Some(id) = header.device_id {
                            let id = id.as_text();
                            let row = devices.entry(id.clone()).or_insert_with(|| DeviceReport {
                                device_id: id,
                                ..DeviceReport::default()
                            });
                            row.observed = true;
                            observe(row, &details.event);
                        }
                    }
                }
            }
            if !page.has_more {
                break;
            }
        }
        let recorded_loss = self
            .journal
            .has_recorded_loss(from, to, bounds.high_water)
            .await?;
        let journal = self.journal.health(&bounds);
        let mut report = WorkstationReport {
            from,
            to,
            observed_from,
            observed_to,
            journal,
            missing: Vec::new(),
            devices: devices.into_values().collect(),
            replacements,
            replacements_without_timestamp,
            batches,
        };
        report.missing = report.missing_data(unreadable, recorded_loss);
        Ok(report)
    }
}

impl WorkstationReport {
    fn missing_data(&self, unreadable: bool, recorded_loss: bool) -> Vec<String> {
        let mut missing = Vec::new();
        if self.observed_from.is_none() {
            missing.push("no_records".to_owned());
        }
        if self
            .journal
            .oldest_retained_at
            .is_none_or(|oldest| self.from < oldest)
        {
            missing.push("retention_does_not_cover_start".to_owned());
        }
        if unreadable {
            missing.push("unreadable_events".to_owned());
        }
        if recorded_loss {
            missing.push("journal_loss_or_unavailable".to_owned());
        }
        if self.devices.iter().any(|row| !row.observed) {
            missing.push("devices_without_observations".to_owned());
        }
        if self.replacements_without_timestamp > 0 {
            missing.push("replacements_without_timestamp".to_owned());
        }
        if !self.batches.is_empty() {
            missing.push("batch_completion_timestamps_unavailable".to_owned());
        }
        missing
    }
}

fn observe(row: &mut DeviceReport, event: &Event) {
    match event {
        Event::Disconnected(_) => row.disconnections = row.disconnections.saturating_add(1),
        Event::ActualChanged(change) if change.resource == ActualResource::Home => {
            match (&change.from, &change.to) {
                (_, ActualState::Resetting) => {
                    row.home_reset_started = row.home_reset_started.saturating_add(1);
                }
                (Some(ActualState::Resetting), ActualState::Steady) => {
                    row.home_reset_confirmed = row.home_reset_confirmed.saturating_add(1);
                }
                (Some(ActualState::Resetting), ActualState::RecoveryRequired) => {
                    row.home_reset_failed = row.home_reset_failed.saturating_add(1);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::event::payload::ActualChanged;
    #[test]
    fn initial_steady_is_not_reset_confirmation() {
        let mut row = DeviceReport::default();
        observe(
            &mut row,
            &Event::ActualChanged(ActualChanged {
                resource: ActualResource::Home,
                from: None,
                to: ActualState::Steady,
            }),
        );
        assert_eq!(row.home_reset_confirmed, 0);
        observe(
            &mut row,
            &Event::ActualChanged(ActualChanged {
                resource: ActualResource::Home,
                from: Some(ActualState::Resetting),
                to: ActualState::Steady,
            }),
        );
        assert_eq!(row.home_reset_confirmed, 1);
    }
    #[test]
    fn connection_interruptions_are_counted_per_device() {
        let mut row = DeviceReport::default();
        observe(
            &mut row,
            &Event::Disconnected(crate::journal::event::payload::Disconnected {
                session_id: crate::journal::event::types::SessionId::from_lease(uuid::Uuid::nil()),
                reason: crate::journal::event::types::DisconnectReason::TransportError,
            }),
        );
        assert_eq!(row.disconnections, 1);
        assert_eq!(row.home_reset_started, 0);
    }
    #[test]
    fn recovery_required_is_failed_reset() {
        let mut row = DeviceReport::default();
        observe(
            &mut row,
            &Event::ActualChanged(ActualChanged {
                resource: ActualResource::Home,
                from: Some(ActualState::Resetting),
                to: ActualState::RecoveryRequired,
            }),
        );
        assert_eq!(row.home_reset_failed, 1);
        assert_eq!(row.home_reset_confirmed, 0);
    }
}
