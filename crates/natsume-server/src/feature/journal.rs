use std::sync::Arc;

use time::UtcOffset;

use crate::{
    component::operator::OperatorComponent,
    db::Database,
    device_control::LiveLeaseView,
    http::{AccessRoutes, bind_routes, handler::journal},
    journal::read::JournalReader,
    journal_query::JournalQuery,
};

pub(crate) struct JournalFeature {
    /// Read-only query state shared by the operator journal routes.
    query: JournalQuery,
    report: crate::journal_query::report::WorkstationReportQuery,
}

impl JournalFeature {
    pub(crate) fn load(
        database: Database,
        reader: JournalReader,
        operator: Arc<OperatorComponent>,
        live: LiveLeaseView,
        utc_offset: UtcOffset,
    ) -> Self {
        let query = JournalQuery::new(reader, operator, live, utc_offset);
        Self {
            report: crate::journal_query::report::WorkstationReportQuery {
                journal: query.clone(),
                database,
            },
            query,
        }
    }

    #[cfg(test)]
    pub(crate) const fn query(&self) -> &JournalQuery {
        &self.query
    }

    pub(crate) fn routes(&self) -> AccessRoutes {
        AccessRoutes {
            operator: bind_routes(journal::operator_routes(), &self.query)
                .into_iter()
                .chain(bind_routes(
                    crate::http::handler::workstation_report::operator_routes(),
                    &self.report,
                ))
                .collect(),
            ..AccessRoutes::new()
        }
    }
}
