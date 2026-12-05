use serde_json::{Value, json};
use snafu::Snafu;

use crate::{
    AttemptReport, AttemptState, GenerationFailure, JobIdRangeError, JobIdentity, PrintAdmission,
    PrintAttempt, PrintClaim, PrintClientIssued, PrintClientPair, PrintDocument,
    PrintGenerationFailure, PrintPrinter, PrintRegistration, PrintRequest, PrintState,
    is_canonical_uuid_v7, is_lowercase_sha256, job_id_to_u32, paths,
};

#[derive(Debug, Snafu)]
enum TestError {
    #[snafu(context(false), display("json error"))]
    Json { source: serde_json::Error },
}

const VALID_ID: &str = "01900000-0000-7000-8000-00000000000a";
const VALID_SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn sample_print_request() -> PrintRequest {
    PrintRequest {
        request_id: VALID_ID.to_owned(),
        account_id: VALID_ID.to_owned(),
        account: "team001".to_owned(),
        team_name: "Team One".to_owned(),
        seat_label: Some("A-01".to_owned()),
        state: PrintState::Ready,
        document: Some(PrintDocument {
            sha256: VALID_SHA256.to_owned(),
            bytes: 4096,
            pages: 2,
        }),
        admission: Some(PrintAdmission {
            ready_sequence: 5,
            ahead_tasks: 2,
            ahead_pages: 4,
            in_progress_tasks: 1,
        }),
        generation_failure: None,
    }
}

fn sample_print_attempt() -> PrintAttempt {
    PrintAttempt {
        attempt_id: VALID_ID.to_owned(),
        ready_sequence: 1,
        printer_id: VALID_ID.to_owned(),
        client_id: VALID_ID.to_owned(),
        attempt_number: 1,
        queue_name: "Queue".to_owned(),
        label: format!("Natsume/{VALID_ID}"),
        state: AttemptState::Observing,
        claimed_at_unix_ms: 1000,
        prepare_expires_at_unix_ms: 121_000,
        lease_expires_at_unix_ms: 61_000,
        last_contact_at_unix_ms: 2000,
        last_observed_at_unix_ms: Some(2500),
        job_id: Some(42),
        finished_at_unix_ms: None,
        document_sha256: VALID_SHA256.to_owned(),
        document_bytes: 1024,
        document_pages: 1,
    }
}

#[test]
fn canonical_uuid_v7_and_lowercase_sha256_validation() {
    assert!(is_canonical_uuid_v7(VALID_ID));
    for invalid in [
        "01900000-0000-7000-8000-00000000000A",
        "01900000-0000-7000-0000-000000000001",
        "01900000-0000-4000-8000-000000000001",
        "01900000000070008000000000000001",
        "not-a-uuid",
    ] {
        assert!(!is_canonical_uuid_v7(invalid), "accepted {invalid}");
    }

    assert!(is_lowercase_sha256(VALID_SHA256));
    for invalid in [
        "0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef",
        "0123456789abcdef",
        "g123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    ] {
        assert!(!is_lowercase_sha256(invalid), "accepted {invalid}");
    }
}

#[test]
fn source_dtos_round_trip() -> Result<(), TestError> {
    let registration = PrintRegistration {
        request_id: VALID_ID.to_owned(),
        account: "team001".to_owned(),
        original_filename: "main.cpp".to_owned(),
        source_sha256: VALID_SHA256.to_owned(),
    };
    let encoded = serde_json::to_string(&registration)?;
    assert_eq!(
        serde_json::from_str::<PrintRegistration>(&encoded)?,
        registration
    );

    let failure = PrintGenerationFailure {
        code: GenerationFailure::DocumentTooLarge,
    };
    let encoded = serde_json::to_string(&failure)?;
    assert_eq!(encoded, r#"{"code":"document_too_large"}"#);
    assert_eq!(
        serde_json::from_str::<PrintGenerationFailure>(&encoded)?,
        failure
    );

    let request = sample_print_request();
    let encoded = serde_json::to_string(&request)?;
    assert_eq!(serde_json::from_str::<PrintRequest>(&encoded)?, request);
    Ok(())
}

#[test]
fn client_dtos_round_trip() -> Result<(), TestError> {
    let pair = PrintClientPair {
        code: "ABCD-EFGH".to_owned(),
    };
    assert!(serde_json::from_str::<PrintClientPair>(&serde_json::to_string(&pair)?)? == pair);

    let issued = PrintClientIssued {
        printer_id: VALID_ID.to_owned(),
        client_id: VALID_ID.to_owned(),
        token: format!("npc1.{VALID_ID}.{VALID_SHA256}"),
    };
    assert!(serde_json::from_str::<PrintClientIssued>(&serde_json::to_string(&issued)?)? == issued);

    let printer = PrintPrinter {
        printer_id: VALID_ID.to_owned(),
        name: "Hall A".to_owned(),
        client_id: Some(VALID_ID.to_owned()),
        client_confirmed: true,
        pairing_expires_at_unix_ms: None,
    };
    assert_eq!(
        serde_json::from_str::<PrintPrinter>(&serde_json::to_string(&printer)?)?,
        printer
    );

    let claim = PrintClaim {
        request_id: VALID_ID.to_owned(),
        queue_name: "Queue".to_owned(),
    };
    assert_eq!(
        serde_json::from_str::<PrintClaim>(&serde_json::to_string(&claim)?)?,
        claim
    );

    let attempt = sample_print_attempt();
    assert!(attempt.is_active());
    assert_eq!(
        serde_json::from_str::<PrintAttempt>(&serde_json::to_string(&attempt)?)?,
        attempt
    );

    let job = JobIdentity::from_u32("Queue".to_owned(), 42, format!("Natsume/{VALID_ID}"));
    for report in [
        AttemptReport::Contact,
        AttemptReport::Observed(job.clone()),
        AttemptReport::Printed(job),
        AttemptReport::Failed,
        AttemptReport::Unknown,
    ] {
        let encoded = serde_json::to_string(&report)?;
        assert_eq!(serde_json::from_str::<AttemptReport>(&encoded)?, report);
    }
    Ok(())
}

#[test]
fn required_option_rejects_omitted_nullable_fields() -> Result<(), TestError> {
    let request_json = serde_json::to_value(sample_print_request())?;
    for field in ["seat_label", "document", "admission", "generation_failure"] {
        let mut omitted = request_json.clone();
        if let Value::Object(map) = &mut omitted {
            map.remove(field);
        }
        assert!(
            serde_json::from_value::<PrintRequest>(omitted).is_err(),
            "PrintRequest accepted omitted {field}"
        );
    }

    let printer_json = json!({
        "printer_id": VALID_ID,
        "name": "Hall A",
        "client_id": null,
        "client_confirmed": false,
        "pairing_expires_at_unix_ms": null
    });
    assert!(serde_json::from_value::<PrintPrinter>(printer_json.clone()).is_ok());
    for field in ["client_id", "pairing_expires_at_unix_ms"] {
        let mut omitted = printer_json.clone();
        if let Value::Object(map) = &mut omitted {
            map.remove(field);
        }
        assert!(
            serde_json::from_value::<PrintPrinter>(omitted).is_err(),
            "PrintPrinter accepted omitted {field}"
        );
    }

    let attempt_json = serde_json::to_value(sample_print_attempt())?;
    for field in ["last_observed_at_unix_ms", "job_id", "finished_at_unix_ms"] {
        let mut omitted = attempt_json.clone();
        if let Value::Object(map) = &mut omitted {
            map.remove(field);
        }
        assert!(
            serde_json::from_value::<PrintAttempt>(omitted).is_err(),
            "PrintAttempt accepted omitted {field}"
        );
    }
    Ok(())
}

#[test]
fn deny_unknown_fields_rejects_extra_keys() -> Result<(), TestError> {
    let mut request = serde_json::to_value(sample_print_request())?;
    if let Value::Object(map) = &mut request {
        map.insert("extra".to_owned(), json!(true));
    }
    assert!(serde_json::from_value::<PrintRequest>(request).is_err());

    let mut attempt = serde_json::to_value(sample_print_attempt())?;
    if let Value::Object(map) = &mut attempt {
        map.insert("extra".to_owned(), json!(true));
    }
    assert!(serde_json::from_value::<PrintAttempt>(attempt).is_err());

    let report_with_extra = json!({
        "kind": "observed",
        "job": {
            "queue_name": "Queue",
            "job_id": 42,
            "label": format!("Natsume/{VALID_ID}"),
            "extra": true
        }
    });
    assert!(serde_json::from_value::<AttemptReport>(report_with_extra).is_err());

    let contact_with_extra = json!({
        "kind": "contact",
        "extra": true
    });
    assert!(serde_json::from_value::<AttemptReport>(contact_with_extra).is_err());
    Ok(())
}

#[test]
fn job_id_u32_conversions_enforce_positive_u32_range() {
    assert_eq!(job_id_to_u32(1), Ok(1));
    assert_eq!(job_id_to_u32(i64::from(u32::MAX)), Ok(u32::MAX));
    for invalid in [i64::MIN, -1, 0, i64::from(u32::MAX) + 1, i64::MAX] {
        assert_eq!(job_id_to_u32(invalid), Err(JobIdRangeError));
    }

    let mut attempt = sample_print_attempt();
    assert_eq!(attempt.job_id_u32(), Ok(Some(42)));
    attempt.job_id = None;
    assert_eq!(attempt.job_id_u32(), Ok(None));
    attempt.job_id = Some(0);
    assert_eq!(attempt.job_id_u32(), Err(JobIdRangeError));

    let bad_job = JobIdentity {
        queue_name: "Queue".to_owned(),
        job_id: i64::from(u32::MAX) + 1,
        label: format!("Natsume/{VALID_ID}"),
    };
    assert_eq!(bad_job.job_id_u32(), Err(JobIdRangeError));
}

#[test]
fn path_constants_and_builders_match_api_v2_routes() {
    assert_eq!(paths::REQUESTS, format!("/api/v2{}", paths::REQUESTS_ROUTE));
    assert_eq!(
        paths::CLIENT_PAIR,
        format!("/api/v2{}", paths::CLIENT_PAIR_ROUTE)
    );
    assert_eq!(
        paths::CLIENT_CONFIRMATION,
        format!("/api/v2{}", paths::CLIENT_CONFIRMATION_ROUTE)
    );
    assert_eq!(
        paths::CLIENT_CLAIMS,
        format!("/api/v2{}", paths::CLIENT_CLAIMS_ROUTE)
    );
    assert_eq!(
        paths::CLIENT_ATTEMPTS_CURRENT,
        format!("/api/v2{}", paths::CLIENT_ATTEMPTS_CURRENT_ROUTE)
    );
    assert_eq!(
        paths::request(VALID_ID),
        format!("/api/v2/print/requests/{VALID_ID}")
    );
    assert_eq!(
        paths::request_generation_failure(VALID_ID),
        format!("/api/v2/print/requests/{VALID_ID}/generation-failure")
    );
    assert_eq!(
        paths::request_document(VALID_ID),
        format!("/api/v2/print/requests/{VALID_ID}/document")
    );
    assert_eq!(
        paths::client_attempt(VALID_ID),
        format!("/api/v2/print/client/attempts/{VALID_ID}")
    );
    assert_eq!(
        paths::client_attempt_job(VALID_ID),
        format!("/api/v2/print/client/attempts/{VALID_ID}/job")
    );
    assert_eq!(
        paths::client_attempt_reports(VALID_ID),
        format!("/api/v2/print/client/attempts/{VALID_ID}/reports")
    );
    assert_eq!(
        paths::client_attempt_document(VALID_ID),
        format!("/api/v2/print/client/attempts/{VALID_ID}/document")
    );
}
