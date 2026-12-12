//! Administrator report adapter.
use crate::{
    http::{Routes, error::ApiError, middleware},
    journal_query::{
        QueryError,
        report::{ReportError, WorkstationReportQuery},
    },
};
use axum::{
    Json,
    extract::{RawQuery, State},
    response::{IntoResponse, Response},
    routing::get,
};

pub(crate) fn operator_routes() -> Routes<WorkstationReportQuery> {
    vec![(
        "/workstation-report",
        middleware::require_admin(get(report)),
    )]
}

async fn report(State(state): State<WorkstationReportQuery>, RawQuery(raw): RawQuery) -> Response {
    let range = super::journal::query::window(raw.as_deref());
    let result = match range {
        Ok(range) => state.report(range.from, range.to).await,
        Err(error) => Err(ReportError::Journal { source: error }),
    };
    match result {
        Ok(report) => Json(report).into_response(),
        Err(ReportError::Journal {
            source: QueryError::Invalid | QueryError::Number { .. },
        }) => ApiError::invalid_request("workstation_report_query_invalid").into_response(),
        Err(ReportError::Journal {
            source:
                QueryError::Read {
                    source: crate::journal::read::ReadError::Unavailable,
                },
        }) => ApiError::unavailable("journal_unavailable").into_response(),
        Err(error) => {
            ApiError::internal_error_from(error, "workstation_report_failed").into_response()
        }
    }
}
