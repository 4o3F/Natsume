use axum::body::to_bytes;
use snafu::Snafu;
use tracing::instrument::WithSubscriber as _;

use crate::{
    component::{
        contest::ContestError,
        device::DeviceError,
        import::{ImportError, InputError, InputErrorKind},
        operator::OperatorError,
    },
    config::LogLevel,
    http::handler::{contest, device, import, operator},
    logging::tests::{CapturedLogs, SubscriberTestGuard},
};

use super::{ApiError, IntoResponse as _, StatusCode};

const CAUSE_CANARY: &str = "internal_cause_canary";
const RESPONSE_BODY_LIMIT_BYTES: usize = 4 * 1024;

#[tokio::test]
async fn invalid_username_response_identifies_the_excel_cell_and_supported_contract() {
    let response = import::map_error(ImportError::InvalidWorkbook {
        source: InputError {
            row: Some(3),
            column: Some(4),
            kind: InputErrorKind::InvalidIdentifier,
        },
    })
    .into_response();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), RESPONSE_BODY_LIMIT_BYTES)
        .await
        .unwrap_or_else(|error| panic!("error response must be readable: {error}"));
    let body: serde_json::Value = serde_json::from_slice(&body)
        .unwrap_or_else(|error| panic!("error response must be JSON: {error}"));
    assert_eq!(
        body,
        serde_json::json!({
            "title": "Teams row 3, column 4: expected a CCS ID: 1-36 ASCII letters, digits, _, . or -; no leading . or -, no trailing .",
            "status": 400,
            "code": "IMPORT_CANDIDATE_INVALID",
        })
    );
}

#[tokio::test]
async fn the_internal_cause_is_logged_and_never_reaches_the_response() -> Result<(), TestFailure> {
    let _subscriber_guard = SubscriberTestGuard::acquire();
    let captured = CapturedLogs::default();
    let subscriber = captured.subscriber(LogLevel::Trace);
    let causes = async {
        let mut causes = Vec::new();
        for (error, cause, status) in operator_causes() {
            let rendered = operator::map_error(error);
            assert_cause_stays_internal(rendered, cause, status).await?;
            causes.push(cause);
        }
        for (error, cause, status) in contest_causes() {
            let rendered = contest::map_error(error);
            assert_cause_stays_internal(rendered, cause, status).await?;
            causes.push(cause);
        }
        for (error, cause, status) in device_causes() {
            let rendered = device::map_error(error);
            assert_cause_stays_internal(rendered, cause, status).await?;
            causes.push(cause);
        }
        for (error, cause, status) in import_causes() {
            let rendered = import::map_error(error);
            assert_cause_stays_internal(rendered, cause, status).await?;
            causes.push(cause);
        }
        // The failures with no typed error to match on carry a caller-chosen
        // static cause; the canary proves it stays out of the response.
        for (error, status) in [
            (
                ApiError::authentication_failed(CAUSE_CANARY),
                StatusCode::UNAUTHORIZED,
            ),
            (
                ApiError::authorization_denied(CAUSE_CANARY),
                StatusCode::FORBIDDEN,
            ),
            (
                ApiError::invalid_request(CAUSE_CANARY),
                StatusCode::BAD_REQUEST,
            ),
            (ApiError::conflict(CAUSE_CANARY), StatusCode::CONFLICT),
            (ApiError::not_found(CAUSE_CANARY), StatusCode::NOT_FOUND),
            (
                ApiError::internal_error(CAUSE_CANARY),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            assert_cause_stays_internal(error, CAUSE_CANARY, status).await?;
            causes.push(CAUSE_CANARY);
        }
        Ok::<_, TestFailure>(causes)
    }
    .with_subscriber(subscriber)
    .await?;

    let output = captured
        .text()
        .map_err(|()| TestFailure::LogCaptureFailed)?;
    if output.matches("cause=").count() != causes.len() {
        return Err(TestFailure::CauseWasNotLogged);
    }
    for cause in causes {
        if !output.contains(&format!("cause=\"{cause}\"")) {
            return Err(TestFailure::CauseWasNotLogged);
        }
        // A compile-time constant discriminant, never request-derived text.
        if cause.is_empty()
            || !cause
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        {
            return Err(TestFailure::CauseWasNotAStaticDiscriminant);
        }
    }
    Ok(())
}

async fn assert_cause_stays_internal(
    error: ApiError,
    cause: &str,
    expected_status: StatusCode,
) -> Result<(), TestFailure> {
    let response = error.into_response();
    if response.status() != expected_status {
        return Err(TestFailure::PublishedStatusChanged);
    }
    if response
        .headers()
        .values()
        .any(|value| value.to_str().is_ok_and(|value| value.contains(cause)))
    {
        return Err(TestFailure::CauseEscapedIntoTheResponse);
    }
    let body = to_bytes(response.into_body(), RESPONSE_BODY_LIMIT_BYTES)
        .await
        .map_err(|source| TestFailure::from(crate::test_error::TestError::from(source)))?;
    let body = std::str::from_utf8(&body)
        .map_err(|source| TestFailure::from(crate::test_error::TestError::from(source)))?;
    if body.contains(cause) {
        return Err(TestFailure::CauseEscapedIntoTheResponse);
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "the compatibility table covers each operator failure mapping"
)]
fn operator_causes() -> [(OperatorError, &'static str, StatusCode); 17] {
    [
        (
            OperatorError::SignInBusy,
            "operator_sign_in_busy",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            OperatorError::CredentialsTooLong,
            "operator_credentials_too_long",
            StatusCode::BAD_REQUEST,
        ),
        (
            OperatorError::AuthenticationFailed,
            "operator_authentication_failed",
            StatusCode::UNAUTHORIZED,
        ),
        (
            OperatorError::SessionAuthenticationFailed,
            "operator_session_authentication_failed",
            StatusCode::UNAUTHORIZED,
        ),
        (
            OperatorError::InvalidSessionCredential,
            "operator_invalid_session_credential",
            StatusCode::UNAUTHORIZED,
        ),
        (
            OperatorError::AuthorizationDenied,
            "operator_authorization_denied",
            StatusCode::FORBIDDEN,
        ),
        (
            OperatorError::PersistenceFailed {
                source: crate::db::PersistenceError::invalid("persisted facts"),
            },
            "operator_persistence_failed",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::PasswordTaskFailed {
                source: task_failure().into(),
            },
            "operator_password_task_failed",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::PasswordVerificationFailed,
            "operator_password_verification_failed",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::InvalidPersistedIdentity {
                source: uuid::Uuid::parse_str("invalid")
                    .err()
                    .unwrap_or_else(|| panic!("invalid UUID fixture")),
            },
            "operator_invalid_persisted_identity",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::InvalidPersistedRole,
            "operator_invalid_persisted_role",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::EntropyUnavailable {
                source: getrandom::Error::UNSUPPORTED,
            },
            "operator_entropy_unavailable",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::InvalidHashingParameters {
                source: argon2::Error::MemoryTooLittle,
            },
            "operator_invalid_hashing_parameters",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::SaltEncodingFailed {
                source: argon2::password_hash::phc::Error::SaltTooShort,
            },
            "operator_salt_encoding_failed",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::PasswordHashingFailed {
                source: argon2::password_hash::Error::Crypto,
            },
            "operator_password_hashing_failed",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            OperatorError::EmptyLoginName,
            "operator_empty_login_name",
            StatusCode::BAD_REQUEST,
        ),
        (
            OperatorError::PasswordMismatch,
            "operator_password_mismatch",
            StatusCode::BAD_REQUEST,
        ),
    ]
}

fn contest_causes() -> [(ContestError, &'static str, StatusCode); 1] {
    [(
        ContestError::PersistenceFailed {
            source: crate::db::PersistenceError::invalid("persisted facts"),
        },
        "contest_persistence_failed",
        StatusCode::INTERNAL_SERVER_ERROR,
    )]
}

fn device_causes() -> [(DeviceError, &'static str, StatusCode); 4] {
    [
        (
            DeviceError::ServerStopping,
            "server_stopping",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            DeviceError::DeviceNotFound,
            "device_not_found",
            StatusCode::NOT_FOUND,
        ),
        (
            DeviceError::InvalidPersistedFacts {
                source: crate::db::PersistenceError::invalid("persisted facts"),
            },
            "device_invalid_persisted_facts",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            DeviceError::PersistenceFailed {
                source: crate::db::PersistenceError::invalid("persisted facts"),
            },
            "device_persistence_failed",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ]
}

fn import_causes() -> [(ImportError, &'static str, StatusCode); 8] {
    [
        (
            ImportError::InvalidWorkbook {
                source: InputError {
                    row: None,
                    column: None,
                    kind: InputErrorKind::EmptyRoster,
                },
            },
            "import_workbook_invalid",
            StatusCode::BAD_REQUEST,
        ),
        (
            ImportError::CandidateInvalid,
            "import_candidate_invalid",
            StatusCode::BAD_REQUEST,
        ),
        (
            ImportError::CandidatePending,
            "import_candidate_pending",
            StatusCode::CONFLICT,
        ),
        (
            ImportError::CandidateUnavailable,
            "import_candidate_unavailable",
            StatusCode::NOT_FOUND,
        ),
        (
            ImportError::PreviewStale,
            "import_preview_stale",
            StatusCode::CONFLICT,
        ),
        (
            ImportError::EntropyUnavailable {
                source: getrandom::Error::UNSUPPORTED,
            },
            "import_entropy_unavailable",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            ImportError::VaultFailure {
                source: crate::vault::VaultError::RecordOpenFailed {
                    source: chacha20poly1305::aead::Error,
                },
            },
            "import_vault_failure",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            ImportError::PersistenceFailure {
                source: crate::db::PersistenceError::invalid("persisted facts"),
            },
            "import_persistence_failure",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ]
}

#[derive(Debug, Snafu)]
enum TestFailure {
    #[snafu(context(false), display("test infrastructure operation failed"))]
    Source {
        #[snafu(source(from(crate::test_error::TestError, Box::new)))]
        source: Box<crate::test_error::TestError>,
    },
    #[snafu(display("captured HTTP error logs could not be read"))]
    LogCaptureFailed,
    #[snafu(display("an HTTP error response body could not be read"))]
    ResponseBodyWasNotReadable,
    #[snafu(display("the published HTTP error status changed"))]
    PublishedStatusChanged,
    #[snafu(display("the internal failure cause escaped into the HTTP response"))]
    CauseEscapedIntoTheResponse,
    #[snafu(display("the internal failure cause was not logged"))]
    CauseWasNotLogged,
    #[snafu(display("an internal failure cause was not a static discriminant"))]
    CauseWasNotAStaticDiscriminant,
    #[snafu(display("the non-pending Enrollment decision mapping changed"))]
    EnrollmentDecisionMappingChanged,
}

#[tokio::test]
async fn operator_form_errors_have_distinct_codes_without_session_unauthorized() {
    for (error, status, code) in [
        (
            operator::map_error(OperatorError::LoginNameConflict),
            StatusCode::CONFLICT,
            "OPERATOR_LOGIN_NAME_CONFLICT",
        ),
        (
            operator::map_error(OperatorError::LastAdmin),
            StatusCode::CONFLICT,
            "OPERATOR_LAST_ADMIN",
        ),
        (
            operator::map_error(OperatorError::CredentialChanged),
            StatusCode::CONFLICT,
            "OPERATOR_CREDENTIAL_CHANGED",
        ),
        (
            operator::map_error(OperatorError::LinkUnavailable),
            StatusCode::GONE,
            "OPERATOR_LINK_UNAVAILABLE",
        ),
        (
            operator::map_password_change_error(OperatorError::AuthenticationFailed),
            StatusCode::BAD_REQUEST,
            "OPERATOR_CURRENT_PASSWORD_INVALID",
        ),
        (
            operator::logout_required(),
            StatusCode::CONFLICT,
            "OPERATOR_LOGOUT_REQUIRED",
        ),
    ] {
        let response = error.into_response();
        assert_eq!(response.status(), status);
        let bytes = to_bytes(response.into_body(), RESPONSE_BODY_LIMIT_BYTES)
            .await
            .unwrap_or_else(|error| panic!("error body: {error}"));
        let body: serde_json::Value =
            serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("error JSON: {error}"));
        assert_eq!(body["code"], code);
        assert_ne!(body["status"], 401);
    }
}

fn task_failure() -> tokio::task::JoinError {
    std::thread::spawn(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap_or_else(|error| panic!("runtime: {error}"));
        runtime.block_on(async {
            tokio::spawn(async { panic!("test task failure") })
                .await
                .unwrap_err()
        })
    })
    .join()
    .unwrap_or_else(|_| panic!("task fixture thread failed"))
}

#[tokio::test]
async fn persistence_reports_preserve_the_chain_once_without_bound_values() {
    use crate::{
        db::{Database, DatabaseConfig, PersistenceError, TransactionError},
        diesel_schema::accounts,
    };
    use diesel::{ExpressionMethods as _, RunQueryDsl as _};
    let _subscriber_guard = SubscriberTestGuard::acquire();
    let directory = tempfile::tempdir().unwrap_or_else(|error| panic!("fixture: {error}"));
    let database = Database::connect_and_migrate(&DatabaseConfig::new(
        directory.path().join("database.sqlite3"),
        true,
    ))
    .await
    .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    let captured = CapturedLogs::default();
    let subscriber = captured.subscriber(LogLevel::Trace);
    let response = async {
        let result = database
            .write(|transaction| {
                diesel::insert_into(accounts::table)
                    .values((
                        accounts::account_id.eq("bound-secret-canary"),
                        accounts::domjudge_username.eq("credential-secret-canary"),
                        accounts::credential_revision.eq(1_i64),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                diesel::insert_into(accounts::table)
                    .values((
                        accounts::account_id.eq("bound-secret-canary"),
                        accounts::domjudge_username.eq("credential-secret-canary"),
                        accounts::credential_revision.eq(1_i64),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)
            })
            .await;
        let Err(error) = result.map_err(TransactionError::into_error) else {
            panic!("duplicate fixture insert must fail");
        };
        contest::map_error(ContestError::PersistenceFailed { source: error }).into_response()
    }
    .with_subscriber(subscriber)
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = to_bytes(response.into_body(), RESPONSE_BODY_LIMIT_BYTES)
        .await
        .unwrap_or_else(|error| panic!("response: {error}"));
    assert_eq!(
        body.as_ref(),
        br#"{"title":"Internal Server Error","status":500,"code":"INTERNAL_ERROR"}"#
    );
    let logs = captured.text().unwrap_or_else(|()| panic!("captured logs"));
    assert!(logs.contains("contest current facts could not be read"));
    assert!(logs.contains("the persistence query failed"));
    assert!(
        logs.contains("UNIQUE constraint failed: accounts.domjudge_username")
            || logs.contains("UNIQUE constraint failed: accounts.account_id")
    );
    assert_eq!(logs.matches("HTTP request failed").count(), 1);
    assert!(!logs.contains("bound-secret-canary"));
    assert!(!logs.contains("credential-secret-canary"));
}
