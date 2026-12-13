//! Bounds keep the public incident board below 17 KiB within one 64 KiB frame.

pub const MAX_ACTIVE: usize = 4;
pub const MAX_RESOLVED: usize = 3;
pub const MAX_UPDATES: usize = 4;
pub const TITLE_BYTES: usize = 96;
pub const MESSAGE_BYTES: usize = 512;
pub const MAX_SAFE_INTEGER: i64 = (1_i64 << 53) - 1;

/// Trim surrounding spaces while rejecting line breaks and other control characters.
#[must_use]
pub fn normalize(text: &str, limit: usize) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty()
        && trimmed.len() <= limit
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')))
    .then_some(trimmed)
}

/// Stored and transmitted text must already be canonical.
#[must_use]
pub fn valid_text(text: &str, limit: usize) -> bool {
    normalize(text, limit) == Some(text)
}

#[cfg(test)]
mod tests {
    use prost::Message as _;

    use super::*;
    use crate::generated::{Incident, IncidentBoard, IncidentUpdate};

    #[test]
    fn public_text_requires_a_single_bounded_line() {
        assert_eq!(normalize("  官网  ", 6), Some("官网"));
        assert!(!valid_text(" 官网", 10));
        assert!(valid_text("官网", 6));
        for text in ["官网", " ", "a\n", "\tb", "\0", "a\u{2028}", "a\u{2029}"] {
            assert_eq!(normalize(text, 5), None);
        }
    }

    #[test]
    fn full_incident_board_fits_its_control_message_budget() {
        let mut board = IncidentBoard {
            revision: MAX_SAFE_INTEGER,
            server_time_ms: MAX_SAFE_INTEGER,
            incidents: Vec::new(),
        };
        let mut revision = MAX_SAFE_INTEGER;
        for index in 0..MAX_ACTIVE + MAX_RESOLVED {
            let mut item = Incident {
                incident_id: format!("018f8e40-aaa1-7000-8000-{index:012x}"),
                title: "t".repeat(TITLE_BYTES),
                updates: Vec::new(),
            };
            for step in 0..MAX_UPDATES {
                let status = if index >= MAX_ACTIVE && step == 0 {
                    "resolved"
                } else {
                    "investigating"
                };
                item.updates.push(IncidentUpdate {
                    revision,
                    status: status.into(),
                    message: "m".repeat(MESSAGE_BYTES),
                    created_at_unix_ms: MAX_SAFE_INTEGER,
                });
                revision -= 1;
            }
            board.incidents.push(item);
        }
        assert!(board.encoded_len() < 17 * 1024);
    }
}
