use super::*;
use diesel::{ExpressionMethods as _, QueryDsl as _};

type TestResult = Result<(), crate::test_error::TestError>;

fn json_request(
    method: Method,
    path: &str,
    cookie: &str,
    value: &Value,
) -> Result<Request<Body>, crate::test_error::TestError> {
    Ok(Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))?)
}

async fn authenticated(
    fixture: &TestDatabase,
) -> Result<(Router, String, Uuid, feature::LoadedServer), crate::test_error::TestError> {
    let operator = seed_operator(&fixture.database, LOGIN_NAME, PASSWORD).await?;
    let loaded = server(fixture)?;
    let application = loaded.http_router(unused_web_root());
    let login = drive(&application, login_request(LOGIN_NAME, PASSWORD)?).await?;
    assert_eq!(login.status, StatusCode::OK);
    let cookie = header_text(&login.headers, &header::SET_COOKIE)?
        .split(';')
        .next()
        .ok_or(crate::test_error::TestError::missing("cookie"))?
        .to_owned();
    Ok((application, cookie, operator, loaded))
}

#[tokio::test]
async fn layout_replacement_validates_objects_and_preserves_last_success() -> TestResult {
    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = TestDatabase::new().await?;
    let (application, cookie, _, _loaded) = authenticated(&fixture).await?;
    let path = "/api/v2/workstation-layout";
    let initial = drive(&application, cookie_request(Method::GET, path, &cookie)?).await?;
    assert_eq!(initial.status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&initial.body)?,
        serde_json::json!({"areas":[],"positions":[],"device_groups":[]})
    );
    fixture
        .database
        .write(|tx| {
            use crate::diesel_schema::seats;
            diesel::insert_into(seats::table)
                .values((seats::seat_id.eq("seat-a"), seats::seat_code.eq("A01")))
                .execute(tx.connection())
                .map_err(crate::db::PersistenceError::from)
        })
        .await?;
    let layout = serde_json::json!({"areas":[{"name":"Hall","rows":2,"columns":3}],"positions":[{"seat_id":"seat-a","area":"Hall","row":1,"column":2}],"device_groups":[]});
    assert_eq!(
        drive(
            &application,
            json_request(Method::PUT, path, &cookie, &layout)?
        )
        .await?
        .status,
        StatusCode::NO_CONTENT
    );
    for invalid in [
        serde_json::json!({"areas":[{"name":"Hall","rows":2,"columns":3}],"positions":[{"seat_id":"missing","area":"Hall","row":1,"column":2}],"device_groups":[]}),
        serde_json::json!({"areas":[{"name":"Hall","rows":2,"columns":3}],"positions":[{"seat_id":"seat-a","area":"Hall","row":3,"column":2}],"device_groups":[]}),
        serde_json::json!({"areas":[],"positions":[],"device_groups":[{"name":"Group","device_ids":["missing"]}]}),
    ] {
        assert_eq!(
            drive(
                &application,
                json_request(Method::PUT, path, &cookie, &invalid)?
            )
            .await?
            .status,
            StatusCode::BAD_REQUEST
        );
        let read = drive(&application, cookie_request(Method::GET, path, &cookie)?).await?;
        assert_eq!(serde_json::from_slice::<Value>(&read.body)?, layout);
    }
    let empty = serde_json::json!({"areas":[],"positions":[],"device_groups":[]});
    assert_eq!(
        drive(
            &application,
            json_request(Method::PUT, path, &cookie, &empty)?
        )
        .await?
        .status,
        StatusCode::NO_CONTENT
    );
    let read = drive(&application, cookie_request(Method::GET, path, &cookie)?).await?;
    assert_eq!(serde_json::from_slice::<Value>(&read.body)?, empty);
    Ok(())
}

#[tokio::test]
async fn waiting_updates_are_idempotent_and_reject_stale_revisions() -> TestResult {
    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = TestDatabase::new().await?;
    let (application, cookie, _, _loaded) = authenticated(&fixture).await?;
    let path = "/api/v2/workstation-waiting";
    let initial = drive(&application, cookie_request(Method::GET, path, &cookie)?).await?;
    assert_eq!(initial.status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&initial.body)?,
        serde_json::json!({"revision":0,"contest_name":"","announcement_zh":"","announcement_en":"","photo_rotation_enabled":false,"photo_count":0,"team_count":0})
    );
    let mut update = serde_json::json!({"revision":0,"contest_name":"Contest","announcement_zh":"请等待","announcement_en":"Please wait"});
    let first = drive(
        &application,
        json_request(Method::PUT, path, &cookie, &update)?,
    )
    .await?;
    assert_eq!(first.status, StatusCode::OK);
    let first: Value = serde_json::from_slice(&first.body)?;
    assert_eq!(first["revision"], 1);
    let stale = drive(
        &application,
        json_request(Method::PUT, path, &cookie, &update)?,
    )
    .await?;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    update["revision"] = 1.into();
    let repeated = drive(
        &application,
        json_request(Method::PUT, path, &cookie, &update)?,
    )
    .await?;
    assert_eq!(repeated.status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&repeated.body)?["revision"],
        1
    );
    update["announcement_zh"] = "x".repeat(20_000).into();
    assert_eq!(
        drive(
            &application,
            json_request(Method::PUT, path, &cookie, &update)?
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    let read = drive(&application, cookie_request(Method::GET, path, &cookie)?).await?;
    assert_eq!(serde_json::from_slice::<Value>(&read.body)?, first);
    let empty = serde_json::json!({"revision":1,"contest_name":"","announcement_zh":"","announcement_en":""});
    let withdrawn = drive(
        &application,
        json_request(Method::PUT, path, &cookie, &empty)?,
    )
    .await?;
    assert_eq!(withdrawn.status, StatusCode::OK);
    let mut expected = empty;
    expected["revision"] = 2.into();
    expected["photo_rotation_enabled"] = false.into();
    expected["photo_count"] = 0.into();
    expected["team_count"] = 0.into();
    assert_eq!(serde_json::from_slice::<Value>(&withdrawn.body)?, expected);
    Ok(())
}

#[tokio::test]
async fn report_describes_missing_observations_and_validates_time_ranges() -> TestResult {
    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = crate::journal_query::tests::Fixture::new().await?;
    let application = &fixture.application;
    let cookie = &fixture.admin_cookie;
    let report = drive(
        application,
        cookie_request(
            Method::GET,
            "/api/v2/workstation-report?from=0&to=1",
            cookie,
        )?,
    )
    .await?;
    assert_eq!(report.status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&report.body)?;
    assert_eq!(body["from"], 0);
    assert_eq!(body["to"], 1);
    assert_eq!(body["observed_from"], Value::Null);
    assert_eq!(body["observed_to"], Value::Null);
    assert!(
        body["missing"]
            .as_array()
            .is_some_and(|items| items.contains(&Value::from("no_records")))
    );
    assert_eq!(body["devices"], serde_json::json!([]));
    for query in [
        "from=2&to=1",
        "from=invalid&to=1",
        "from=0&to=1&unknown=true",
    ] {
        assert_eq!(
            drive(
                application,
                cookie_request(
                    Method::GET,
                    &format!("/api/v2/workstation-report?{query}"),
                    cookie
                )?
            )
            .await?
            .status,
            StatusCode::BAD_REQUEST
        );
    }
    Ok(())
}

#[tokio::test]
async fn report_counts_observed_devices_across_midnight_including_both_endpoints() -> TestResult {
    use crate::journal::event::{
        Event,
        payload::{ActualChanged, Disconnected},
        types::{ActualResource, ActualState, DisconnectReason, SessionId},
    };
    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = crate::journal_query::tests::Fixture::new().await?;
    let disconnect = || {
        Event::Disconnected(Disconnected {
            session_id: SessionId::from_lease(Uuid::now_v7()),
            reason: DisconnectReason::TransportError,
        })
    };
    fixture
        .seed(vec![
            fixture.row(86_399_998, disconnect()),
            fixture.row(86_399_999, disconnect()),
            fixture.row(
                86_400_000,
                Event::ActualChanged(ActualChanged {
                    resource: ActualResource::Home,
                    from: Some(ActualState::Resetting),
                    to: ActualState::Steady,
                }),
            ),
            fixture.row(86_400_001, disconnect()),
        ])
        .await?;
    let report = drive(
        &fixture.application,
        cookie_request(
            Method::GET,
            "/api/v2/workstation-report?from=86399999&to=86400000",
            &fixture.admin_cookie,
        )?,
    )
    .await?;
    assert_eq!(report.status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&report.body)?;
    assert_eq!(body["observed_from"], 86_399_999);
    assert_eq!(body["observed_to"], 86_400_000);
    let device = &body["devices"][0];
    assert_eq!(device["device_id"], fixture.device_id.as_text());
    assert_eq!(device["observed"], true);
    assert_eq!(device["disconnections"], 1);
    assert_eq!(device["home_reset_confirmed"], 1);
    Ok(())
}

#[tokio::test]
async fn viewer_can_read_layout_and_waiting_but_cannot_write_or_report() -> TestResult {
    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = TestDatabase::new().await?;
    let (application, cookie, operator, _loaded) = authenticated(&fixture).await?;
    fixture
        .database
        .write(move |tx| {
            use crate::diesel_schema::operator_accounts;
            diesel::update(
                operator_accounts::table
                    .filter(operator_accounts::operator_id.eq(operator.to_string())),
            )
            .set(operator_accounts::role.eq("viewer"))
            .execute(tx.connection())
            .map_err(crate::db::PersistenceError::from)
        })
        .await?;
    for path in ["/api/v2/workstation-layout", "/api/v2/workstation-waiting"] {
        assert_eq!(
            drive(&application, cookie_request(Method::GET, path, &cookie)?)
                .await?
                .status,
            StatusCode::OK
        );
        assert_eq!(
            drive(
                &application,
                json_request(Method::PUT, path, &cookie, &serde_json::json!({}))?
            )
            .await?
            .status,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        drive(
            &application,
            cookie_request(
                Method::GET,
                "/api/v2/workstation-report?from=0&to=1",
                &cookie
            )?
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );
    Ok(())
}
