//! Waiting-page presentation of status incidents.
//!
//! Incidents reuse the announcement band: the contest name stays, and the bilingual
//! announcement is replaced by one plain-text block per incident (heading and message).
//! The band packs the blocks into pages by their measured line counts, so an incident
//! never starts with its heading alone at the bottom of a page, and the shared 9-second
//! clock advances the pages without any new paging state here.

/// One incident reduced to the text the Waiting page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IncidentLine<'a> {
    /// Status of the latest update, as sent by the Daemon.
    pub status: &'a str,
    pub title: &'a str,
    /// Message of the latest update.
    pub message: &'a str,
}

/// English status label shown in front of the title.
fn status_label(status: &str) -> &'static str {
    match status {
        "investigating" => "Investigating",
        "identified" => "Issue Identified",
        "monitoring" => "Monitoring",
        "resolved" => "Issue Resolved",
        _ => "Status Update",
    }
}

/// The most incidents the band lays out; the Daemon sends at most 4 active and 3 resolved,
/// and the band has one slot for each.
pub(super) const MAX_BLOCKS: usize = 7;

/// Plain text of one incident as the band lays it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IncidentBlock {
    /// "Status label · Title".
    pub heading: String,
    /// Message of the latest update; empty when it has none.
    pub message: String,
}

/// One block per incident, in order. Newest-update content only; the text is never parsed
/// as markup. Empty when there is nothing to show.
pub(super) fn blocks<'a>(
    incidents: impl IntoIterator<Item = IncidentLine<'a>>,
) -> Vec<IncidentBlock> {
    incidents
        .into_iter()
        .take(MAX_BLOCKS)
        .map(|incident| IncidentBlock {
            heading: format!("{} · {}", status_label(incident.status), incident.title),
            message: incident.message.to_owned(),
        })
        .collect()
}

/// Maps Daemon incidents to display lines. Incidents without any update are skipped;
/// the first update is the newest.
pub(super) fn lines(
    incidents: &[natsume_workstation_ipc::StatusIncident],
) -> impl Iterator<Item = IncidentLine<'_>> {
    incidents.iter().filter_map(|incident| {
        let latest = incident.updates.first()?;
        Some(IncidentLine {
            status: &latest.status,
            title: &incident.title,
            message: &latest.message,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{IncidentBlock, IncidentLine, MAX_BLOCKS, blocks};

    fn line<'a>(status: &'a str, title: &'a str, message: &'a str) -> IncidentLine<'a> {
        IncidentLine {
            status,
            title,
            message,
        }
    }

    fn block(heading: &str, message: &str) -> IncidentBlock {
        IncidentBlock {
            heading: heading.into(),
            message: message.into(),
        }
    }

    #[test]
    fn no_incidents_produce_no_blocks() {
        assert_eq!(blocks([]).len(), 0);
    }

    #[test]
    fn each_status_has_an_english_label() {
        for (status, label) in [
            ("investigating", "Investigating"),
            ("identified", "Issue Identified"),
            ("monitoring", "Monitoring"),
            ("resolved", "Issue Resolved"),
            ("future", "Status Update"),
        ] {
            assert_eq!(
                blocks([line(status, "Judge delay", "We are checking.")]),
                [block(&format!("{label} · Judge delay"), "We are checking.")]
            );
        }
    }

    #[test]
    fn several_incidents_are_all_present_in_order_and_markup_stays_literal() {
        assert_eq!(
            blocks([
                line("investigating", "<b>Network</b>", "Slow links."),
                line("monitoring", "Printer", ""),
            ]),
            [
                block("Investigating · <b>Network</b>", "Slow links."),
                block("Monitoring · Printer", ""),
            ]
        );
    }

    #[test]
    fn blocks_stop_at_the_slot_count() {
        let many = vec![line("resolved", "Title", "Message"); MAX_BLOCKS + 2];
        assert_eq!(blocks(many).len(), MAX_BLOCKS);
    }
}
