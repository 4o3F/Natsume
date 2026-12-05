use std::sync::Arc;

use crate::http::Routes;

use axum::{
    Extension, Json,
    extract::State,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;

use crate::component::{
    contest::{ContestComponent, SeatFacts},
    operator::OperatorIdentity,
};

pub(super) fn operator_routes() -> Routes<Arc<ContestComponent>> {
    vec![("/seats", get(list_seats))]
}

#[derive(Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct SeatResponse {
    seat_id: String,
    seat_code: String,
}

impl From<SeatFacts> for SeatResponse {
    fn from(facts: SeatFacts) -> Self {
        let SeatFacts { seat_id, seat_code } = facts;
        Self { seat_id, seat_code }
    }
}

pub(in crate::http) async fn list_seats(
    State(state): State<Arc<ContestComponent>>,
    Extension(_identity): Extension<OperatorIdentity>,
) -> Result<Response, crate::http::error::ApiError> {
    let facts = state.list_seats().await?;
    let response = facts
        .into_iter()
        .map(SeatResponse::from)
        .collect::<Vec<_>>();
    Ok(Json(response).into_response())
}
