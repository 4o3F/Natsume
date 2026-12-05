use serde::{Deserialize, Serialize};
use snafu::ensure;

pub(super) use natsume_print_protocol::{
    AttemptReport as Report, AttemptState, DOCUMENT_LIMIT, JobIdentity as Job,
    PrintAttempt as Attempt, PrintClaim, PrintClientIssued as Pairing, PrintClientPair,
    PrintPrinter as PrinterInfo, is_canonical_uuid_v7 as canonical_id, is_lowercase_sha256,
};

use super::error::{ResponseSnafu, Result};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub printer_id: String,
    pub client_id: String,
    pub confirmed: bool,
}

pub(super) fn validate_pairing(pairing: &Pairing) -> Result<()> {
    let prefix = format!("npc1.{}.", pairing.client_id);
    ensure!(
        canonical_id(&pairing.printer_id)
            && canonical_id(&pairing.client_id)
            && pairing
                .token
                .strip_prefix(&prefix)
                .is_some_and(is_lowercase_sha256),
        ResponseSnafu
    );
    Ok(())
}

pub(super) fn validate_printer_info(printer: &PrinterInfo, binding: &Binding) -> Result<()> {
    ensure!(
        printer.printer_id == binding.printer_id
            && printer.client_id.as_ref() == Some(&binding.client_id)
            && printer.client_confirmed
            && !printer.name.is_empty()
            && !printer.name.chars().any(char::is_control)
            && printer.pairing_expires_at_unix_ms.is_none(),
        ResponseSnafu
    );
    Ok(())
}

pub(super) fn validate_attempt(attempt: &Attempt, binding: &Binding, queue: &str) -> Result<()> {
    let document_limit = i64::try_from(DOCUMENT_LIMIT).unwrap_or(i64::MAX);
    ensure!(
        canonical_id(&attempt.attempt_id)
            && attempt.printer_id == binding.printer_id
            && attempt.client_id == binding.client_id
            && attempt.queue_name == queue
            && attempt.label == format!("Natsume/{}", attempt.attempt_id)
            && attempt.ready_sequence > 0
            && (1..=3).contains(&attempt.attempt_number)
            && (1..=document_limit).contains(&attempt.document_bytes)
            && u32::try_from(attempt.document_pages).is_ok_and(|pages| pages > 0)
            && is_lowercase_sha256(&attempt.document_sha256)
            && attempt.job_id_u32().is_ok()
            && (attempt.finished_at_unix_ms.is_none() == attempt.is_active())
            && (attempt.state != AttemptState::Preparing || attempt.job_id.is_none())
            && (!matches!(
                attempt.state,
                AttemptState::Observing | AttemptState::Printed
            ) || attempt.job_id.is_some()),
        ResponseSnafu
    );
    Ok(())
}

pub(super) fn attempt_same_identity(left: &Attempt, right: &Attempt) -> bool {
    left.attempt_id == right.attempt_id
        && left.ready_sequence == right.ready_sequence
        && left.printer_id == right.printer_id
        && left.client_id == right.client_id
        && left.attempt_number == right.attempt_number
        && left.queue_name == right.queue_name
        && left.label == right.label
        && left.document_sha256 == right.document_sha256
        && left.document_bytes == right.document_bytes
        && left.document_pages == right.document_pages
        && left.claimed_at_unix_ms == right.claimed_at_unix_ms
        && left.prepare_expires_at_unix_ms == right.prepare_expires_at_unix_ms
}

pub(super) fn attempt_job(attempt: &Attempt, job_id: u32) -> Job {
    Job::from_u32(attempt.queue_name.clone(), job_id, attempt.label.clone())
}
