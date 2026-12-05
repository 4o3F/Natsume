//! Shared `/api/v2/print/...` path constants and builders.

pub const REQUESTS: &str = "/api/v2/print/requests";
pub const CLIENT_PAIR: &str = "/api/v2/print/client/pair";
pub const CLIENT_CONFIRMATION: &str = "/api/v2/print/client/confirmation";
pub const CLIENT_CLAIMS: &str = "/api/v2/print/client/claims";
pub const CLIENT_ATTEMPTS_CURRENT: &str = "/api/v2/print/client/attempts/current";

pub const REQUESTS_ROUTE: &str = "/print/requests";
pub const REQUEST_ROUTE: &str = "/print/requests/{request_id}";
pub const REQUEST_GENERATION_FAILURE_ROUTE: &str =
    "/print/requests/{request_id}/generation-failure";
pub const REQUEST_DOCUMENT_ROUTE: &str = "/print/requests/{request_id}/document";
pub const CLIENT_PAIR_ROUTE: &str = "/print/client/pair";
pub const CLIENT_CONFIRMATION_ROUTE: &str = "/print/client/confirmation";
pub const CLIENT_CLAIMS_ROUTE: &str = "/print/client/claims";
pub const CLIENT_ATTEMPTS_CURRENT_ROUTE: &str = "/print/client/attempts/current";
pub const CLIENT_ATTEMPT_ROUTE: &str = "/print/client/attempts/{attempt_id}";
pub const CLIENT_ATTEMPT_JOB_ROUTE: &str = "/print/client/attempts/{attempt_id}/job";
pub const CLIENT_ATTEMPT_REPORTS_ROUTE: &str = "/print/client/attempts/{attempt_id}/reports";
pub const CLIENT_ATTEMPT_DOCUMENT_ROUTE: &str = "/print/client/attempts/{attempt_id}/document";

#[must_use]
pub fn request(request_id: &str) -> String {
    format!("{REQUESTS}/{request_id}")
}

#[must_use]
pub fn request_generation_failure(request_id: &str) -> String {
    format!("{REQUESTS}/{request_id}/generation-failure")
}

#[must_use]
pub fn request_document(request_id: &str) -> String {
    format!("{REQUESTS}/{request_id}/document")
}

#[must_use]
pub fn client_attempt(attempt_id: &str) -> String {
    format!("/api/v2/print/client/attempts/{attempt_id}")
}

#[must_use]
pub fn client_attempt_job(attempt_id: &str) -> String {
    format!("/api/v2/print/client/attempts/{attempt_id}/job")
}

#[must_use]
pub fn client_attempt_reports(attempt_id: &str) -> String {
    format!("/api/v2/print/client/attempts/{attempt_id}/reports")
}

#[must_use]
pub fn client_attempt_document(attempt_id: &str) -> String {
    format!("/api/v2/print/client/attempts/{attempt_id}/document")
}
