use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use diesel::connection::SimpleConnection;
use serde_json::{Value, json};

use super::TargetSubmissionBody;
use crate::{
    component::operator::tests::PasswordVerificationTestGuard,
    db::PersistenceError,
    http::tests::{
        TestDatabase, drive, header_text, login_request, request, seed_operator, server,
        unused_web_root,
    },
};

type TestResult = Result<(), crate::test_error::TestError>;

fn body() -> Value {
    json!({"operation_id":"ec7737b0-1b2c-4def-8123-0123456789ab", "scope":{"kind":"all_enabled"}, "action":{"kind":"reset_home"}})
}

#[test]
fn submissions_require_closed_actions_scopes_and_canonical_ids() {
    let valid = body();
    let mut invalid = vec![json!({}), json!({"foreground_target":"contest"})];
    for operation_id in [
        "bad",
        "EC7737B0-1B2C-4DEF-8123-0123456789AB",
        "00000000-0000-0000-0000-000000000000",
    ] {
        let mut input = valid.clone();
        input["operation_id"] = json!(operation_id);
        invalid.push(input);
    }
    for scope in [
        json!({"kind":"devices","device_ids":[]}),
        json!({"kind":"devices","device_ids":["bad"]}),
        json!({"kind":"all_online_enabled"}),
        json!({"kind":"all_enabled", "device_ids":[]}),
        json!({"kind":"unknown"}),
    ] {
        let mut input = valid.clone();
        input["scope"] = scope;
        invalid.push(input);
    }
    for action in [
        json!({"kind":"reset_home","unexpected":true}),
        json!({"kind":"set_foreground","foreground_target":"greeter"}),
        json!({"kind":"set_foreground"}),
        json!({"kind":"power_off"}),
        json!({"kind":"unknown"}),
    ] {
        let mut input = valid.clone();
        input["action"] = action;
        invalid.push(input);
    }
    for input in invalid {
        assert!(
            serde_json::from_value::<TargetSubmissionBody>(input.clone())
                .ok()
                .and_then(TargetSubmissionBody::into_request)
                .is_none(),
            "accepted {input}"
        );
    }
    let mut shutdown = valid.clone();
    shutdown["scope"] = json!({"kind":"all_online_enabled"});
    shutdown["action"] = json!({"kind":"power_off"});
    assert!(matches!(
        serde_json::from_value::<TargetSubmissionBody>(shutdown)
            .ok()
            .and_then(TargetSubmissionBody::into_request),
        Some(super::TargetSubmissionInput::PowerOffAllOnline { .. })
    ));
    for action in [
        json!({"kind":"set_foreground","foreground_target":"contest"}),
        json!({"kind":"set_foreground","foreground_target":"waiting"}),
        json!({"kind":"terminate_session"}),
        json!({"kind":"reset_home"}),
    ] {
        let mut input = valid.clone();
        input["action"] = action;
        assert!(
            serde_json::from_value::<TargetSubmissionBody>(input)
                .ok()
                .and_then(TargetSubmissionBody::into_request)
                .is_some()
        );
    }
}

#[tokio::test]
async fn batch_endpoint_is_admin_only_replayable_and_replaces_old_write_routes() -> TestResult {
    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = TestDatabase::new().await?;
    seed_operator(&fixture.database, "batch-admin", "batch-test-password1!").await?;
    fixture.database.write(|tx| {
        tx.connection().batch_execute("INSERT INTO devices (device_id, machine_hardware_id, evidence_quality, state, created_at_unix_ms) VALUES ('01900000-0000-7000-8000-000000000001','m1','strong','enabled',1), ('01900000-0000-7000-8000-000000000002','m2','strong','disabled',1);").map_err(PersistenceError::from)
    }).await.map_err(crate::test_error::TestError::from)?;
    let loaded = server(&fixture)?;
    let application = loaded.http_router(unused_web_root());
    let path = "/api/v2/target-submissions";
    assert_eq!(
        drive(&application, request(Method::POST, path, "")?)
            .await?
            .status,
        StatusCode::UNAUTHORIZED
    );
    let login = drive(
        &application,
        login_request("batch-admin", "batch-test-password1!")?,
    )
    .await?;
    let cookie = header_text(&login.headers, &header::SET_COOKIE)?
        .split(';')
        .next()
        .ok_or(crate::test_error::TestError::missing("cookie absent"))?
        .to_owned();
    let make_request = |payload: &Value| {
        Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
    };
    let first = drive(&application, make_request(&body())?).await?;
    assert_eq!(first.status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&first.body)?;
    assert_eq!(
        value["results"],
        json!([{"device_id":"01900000-0000-7000-8000-000000000001","status":"submitted"}])
    );
    fixture
        .database
        .write(|tx| {
            tx.connection()
                .batch_execute("UPDATE devices SET state='disabled';")
                .map_err(PersistenceError::from)
        })
        .await
        .map_err(crate::test_error::TestError::from)?;
    let replay = drive(&application, make_request(&body())?).await?;
    assert_eq!(replay.status, StatusCode::OK);
    assert_eq!(replay.body, first.body);
    check_history(&application, path, &cookie, value).await?;
    let mut changed = body();
    changed["action"] = json!({"kind":"terminate_session"});
    assert_eq!(
        drive(&application, make_request(&changed)?).await?.status,
        StatusCode::CONFLICT
    );
    changed["operation_id"] = json!("be7737b0-1b2c-4def-8123-0123456789ab");
    changed["scope"] = json!({"kind":"devices","device_ids":["01900000-0000-7000-8000-000000000001", "01900000-0000-7000-8000-000000000099"]});
    let rejected = drive(&application, make_request(&changed)?).await?;
    assert_eq!(rejected.status, StatusCode::OK);
    let rejected: Value = serde_json::from_slice(&rejected.body)?;
    assert_eq!(rejected["results"][0]["code"], "device_not_enabled");
    assert_eq!(rejected["results"][1]["code"], "device_not_found");
    fixture
        .database
        .write(|tx| {
            tx.connection()
                .batch_execute("UPDATE operator_accounts SET role='viewer';")
                .map_err(PersistenceError::from)
        })
        .await
        .map_err(crate::test_error::TestError::from)?;
    assert_eq!(
        drive(&application, make_request(&body())?).await?.status,
        StatusCode::FORBIDDEN
    );
    Ok(())
}

#[tokio::test]
async fn old_target_write_routes_are_removed() -> TestResult {
    let fixture = TestDatabase::new().await?;
    let loaded = server(&fixture)?;
    let application = loaded.http_router(unused_web_root());
    for (method, old_path, status) in [
        (
            Method::PUT,
            "/api/v2/devices/01900000-0000-7000-8000-000000000001/session-control",
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Method::POST,
            "/api/v2/devices/01900000-0000-7000-8000-000000000001/session-control/actions/terminate",
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            "/api/v2/devices/01900000-0000-7000-8000-000000000001/home/actions/reset",
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(
            drive(&application, request(method, old_path, "")?)
                .await?
                .status,
            status
        );
    }
    Ok(())
}

#[tokio::test]
async fn submission_infrastructure_failure_reports_its_chain_with_the_same_response() -> TestResult
{
    use crate::{
        config::LogLevel,
        logging::tests::{CapturedLogs, SubscriberTestGuard},
    };
    use tracing::instrument::WithSubscriber as _;

    let _guard = SubscriberTestGuard::acquire();
    let fixture = TestDatabase::new().await?;
    seed_operator(&fixture.database, "report-admin", "report-password1!").await?;
    let loaded = server(&fixture)?;
    let application = loaded.http_router(unused_web_root());
    let login = drive(
        &application,
        login_request("report-admin", "report-password1!")?,
    )
    .await?;
    let cookie = header_text(&login.headers, &header::SET_COOKIE)?
        .split(';')
        .next()
        .ok_or(crate::test_error::TestError::missing("cookie absent"))?
        .to_owned();
    fixture.database.write(|tx| {
        tx.connection().batch_execute("CREATE TRIGGER reject_receipt BEFORE INSERT ON target_submission_receipts BEGIN SELECT RAISE(ABORT, 'receipt failure evidence'); END;").map_err(PersistenceError::from)
    }).await?;
    let captured = CapturedLogs::default();
    let response = drive(
        &application,
        Request::post("/api/v2/target-submissions")
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body().to_string()))?,
    )
    .with_subscriber(captured.subscriber(LogLevel::Trace))
    .await?;
    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.body,
        br#"{"title":"Internal Server Error","status":500,"code":"INTERNAL_ERROR"}"#
    );
    let logs = captured.text().unwrap_or_else(|()| panic!("logs"));
    assert!(logs.contains("receipt failure evidence"));
    assert!(logs.contains("the persistence query failed"));
    assert_eq!(logs.matches("HTTP request failed").count(), 1);
    assert!(!logs.contains(&cookie));
    Ok(())
}

async fn check_history(
    application: &axum::Router,
    path: &str,
    cookie: &str,
    value: Value,
) -> TestResult {
    let list = drive(
        application,
        crate::http::tests::cookie_request(Method::GET, path, cookie)?,
    )
    .await?;
    assert_eq!(list.status, StatusCode::OK);
    let recent: Value = serde_json::from_slice(&list.body)?;
    assert_eq!(recent[0]["action"], "reset_home");
    let operation_id = value["operation_id"]
        .as_str()
        .ok_or(crate::test_error::TestError::missing("operation id"))?;
    let detail = drive(
        application,
        crate::http::tests::cookie_request(Method::GET, &format!("{path}/{operation_id}"), cookie)?,
    )
    .await?;
    assert_eq!(detail.status, StatusCode::OK);
    let batch: Value = serde_json::from_slice(&detail.body)?;
    assert_eq!(batch["receipt"], value);
    assert_eq!(batch["versions"][0]["submitted_version"], "1");
    assert_eq!(batch["versions"][0]["current_version"], "1");
    Ok(())
}
