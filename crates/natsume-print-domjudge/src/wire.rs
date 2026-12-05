pub(crate) use natsume_print_protocol::{
    DOCUMENT_LIMIT, PrintGenerationFailure as GenerationFailure, PrintRegistration as Registration,
    is_canonical_uuid_v7 as uuid_v7, is_lowercase_sha256 as sha256,
};
pub use natsume_print_protocol::{
    GenerationFailure as FailureCode, PrintAdmission as Admission, PrintDocument as Document,
    PrintRequest as Fact, PrintState as State,
};

use crate::{Error, Result};

pub(crate) fn validate_fact(fact: &Fact, request_id: &str, account: &str) -> Result<()> {
    let document_limit = i64::try_from(DOCUMENT_LIMIT).unwrap_or(i64::MAX);
    let valid_state = match fact.state {
        State::Preparing => {
            fact.document.is_none() && fact.admission.is_none() && fact.generation_failure.is_none()
        }
        State::GenerationFailed => {
            fact.document.is_none() && fact.admission.is_none() && fact.generation_failure.is_some()
        }
        State::Ready => {
            fact.generation_failure.is_none()
                && fact.document.as_ref().is_some_and(|d| {
                    sha256(&d.sha256) && (1..=document_limit).contains(&d.bytes) && d.pages > 0
                })
                && fact.admission.as_ref().is_some_and(|a| {
                    a.ready_sequence > 0
                        && a.ahead_tasks >= 0
                        && a.ahead_tasks < a.ready_sequence
                        && a.ahead_pages >= a.ahead_tasks
                        && a.in_progress_tasks >= 0
                })
        }
    };
    if fact.request_id != request_id
        || !uuid_v7(&fact.request_id)
        || !uuid_v7(&fact.account_id)
        || fact.account != account
        || !valid_state
    {
        return Err(Error::InvalidResponse);
    }
    Ok(())
}

pub(crate) fn same_registration(left: &Fact, right: &Fact) -> bool {
    left.account_id == right.account_id
        && left.account == right.account
        && left.team_name == right.team_name
        && left.seat_label == right.seat_label
}

#[cfg(test)]
mod tests {
    use super::uuid_v7;

    #[test]
    fn request_id_requires_canonical_uuid_v7_and_rfc_variant() {
        assert!(uuid_v7("01900000-0000-7000-8000-00000000000a"));
        for id in [
            "01900000-0000-7000-8000-00000000000A",
            "01900000-0000-7000-0000-000000000001",
            "01900000-0000-4000-8000-000000000001",
            "01900000000070008000000000000001",
        ] {
            assert!(!uuid_v7(id), "invalid ID accepted: {id}");
        }
    }
}
