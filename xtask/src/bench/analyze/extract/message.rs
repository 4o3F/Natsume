use std::{borrow::Cow, collections::HashMap};

use regex::Regex;
use serde_json::Value;
use snafu::{OptionExt as _, ensure};

use super::{DataError, InvalidSnafu, io};

const NOTES: [(&str, &str); 8] = [
    ("server mode running", "server_mode_running"),
    ("database ready", "database_ready"),
    ("server state ready", "server_state_ready"),
    ("TLS identity loaded", "tls_identity_loaded"),
    ("listener bound", "listener_bound"),
    ("graceful shutdown initiated", "shutdown_initiated"),
    ("graceful shutdown completed", "shutdown_completed"),
    ("School logo could not be read", "logo_read_failed"),
];

pub(super) fn decode(message: &Value) -> Result<Cow<'_, str>, DataError> {
    match message {
        Value::String(text) => Ok(Cow::Borrowed(text)),
        Value::Null => Ok(Cow::Borrowed("")),
        Value::Array(bytes) => Ok(Cow::Owned(io::decode_bytes(bytes))),
        _ => InvalidSnafu {
            reason: "Invalid journal message",
        }
        .fail(),
    }
}

pub(super) struct Parser {
    field: Regex,
    level: Regex,
    route: Regex,
}

pub(super) struct Message<'a> {
    text: &'a str,
    fields: HashMap<&'a str, Cow<'a, str>>,
    pub(super) level: Option<&'a str>,
}

pub(super) struct Http<'a> {
    pub(super) level: &'a str,
    pub(super) event: &'static str,
    pub(super) method: &'a str,
    pub(super) route: &'a str,
    pub(super) status: &'a str,
    pub(super) duration: &'a str,
    pub(super) code: &'a str,
    pub(super) cause: &'a str,
    pub(super) actor: &'a str,
}

impl Parser {
    pub(super) fn new() -> Result<Self, DataError> {
        Ok(Self {
            field: Regex::new(
                r#"(?-u:\b)([a-zA-Z_][a-zA-Z0-9_.]*)=("(?:[^"\\]|\\[^\r\n\u2028\u2029])*"|(?:\{[a-z_]+\}|[^\s}\uFEFF]|\x85)+)"#,
            )?,
            level: Regex::new(r"(?-u:\b)(TRACE|DEBUG|INFO|WARN|ERROR)(?-u:\b)")?,
            route: Regex::new(r"^/api/v2(?:/(?:[a-z][a-z-]*|\{[a-z_]+\}))*$")?,
        })
    }

    pub(super) fn parse<'a>(&self, text: &'a str) -> Result<Message<'a>, DataError> {
        let mut fields = HashMap::new();
        for capture in self.field.captures_iter(text) {
            let (_, [name, raw]) = capture.extract();
            let value = if raw.starts_with('"') {
                Cow::Owned(serde_json::from_str::<String>(raw)?)
            } else {
                Cow::Borrowed(raw)
            };
            ensure!(
                fields.get(name).is_none_or(|existing| existing == &value),
                InvalidSnafu {
                    reason: "Conflicting duplicated tracing field"
                }
            );
            fields.insert(name, value);
        }
        Ok(Message {
            text,
            fields,
            level: self.level.find(text).map(|matched| matched.as_str()),
        })
    }

    pub(super) fn request<'a>(
        &self,
        message: &'a Message<'_>,
    ) -> Result<Option<Http<'a>>, DataError> {
        let event = if message.text.contains("HTTP request completed") {
            "completed"
        } else if message.text.contains("HTTP request rejected") {
            "rejected"
        } else {
            return Ok(None);
        };
        let route = message
            .field("route")
            .or_else(|| message.field("http.route"))
            .unwrap_or_default();
        ensure!(
            matches!(route, "" | "<unknown>" | "<unmatched>" | "/") || self.route.is_match(route),
            InvalidSnafu {
                reason: "Non-templated or unsupported request route"
            }
        );
        let status = message
            .field("status")
            .or_else(|| message.field("http.response.status_code"))
            .unwrap_or_default();
        ensure!(
            status.is_empty()
                || matches!(status.as_bytes(), [b'1'..=b'5', b'0'..=b'9', b'0'..=b'9']),
            InvalidSnafu {
                reason: "Invalid HTTP status"
            }
        );
        let duration = message.field("duration_us").unwrap_or_default();
        ensure!(
            duration.bytes().all(|byte| byte.is_ascii_digit()),
            InvalidSnafu {
                reason: "Invalid request duration"
            }
        );
        ensure!(
            event != "completed" || (!status.is_empty() && !duration.is_empty()),
            InvalidSnafu {
                reason: "Completed request missing status or duration"
            }
        );
        let method = message
            .field("method")
            .or_else(|| message.field("http.request.method"))
            .unwrap_or_default();
        ensure!(
            matches!(
                method,
                "" | "GET"
                    | "POST"
                    | "PUT"
                    | "PATCH"
                    | "DELETE"
                    | "HEAD"
                    | "OPTIONS"
                    | "CONNECT"
                    | "TRACE"
            ),
            InvalidSnafu {
                reason: "Unsupported HTTP method"
            }
        );
        let level = message.level.context(InvalidSnafu {
            reason: "Missing tracing level",
        })?;
        let actor = message.field("actor_id").unwrap_or_default();
        ensure!(
            actor.is_empty() || message.field("actor_kind") == Some("operator"),
            InvalidSnafu {
                reason: "Unsupported actor kind"
            }
        );
        Ok(Some(Http {
            level,
            event,
            method,
            route,
            status,
            duration,
            code: message.category("code"),
            cause: message.category("cause"),
            actor,
        }))
    }
}

impl Message<'_> {
    pub(super) fn field(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(AsRef::as_ref)
    }

    fn category(&self, key: &str) -> &str {
        self.field(key)
            .filter(|value| {
                value.len() <= 101
                    && value.starts_with(|c: char| c.is_ascii_alphabetic())
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-'))
            })
            .unwrap_or_default()
    }

    pub(super) fn note(&self) -> (&'static str, &str) {
        let event = NOTES
            .iter()
            .find(|(phrase, _)| self.text.contains(phrase))
            .map_or("other", |(_, event)| *event);
        let port = self
            .field("listen_address")
            .and_then(|address| address.rsplit(':').next())
            .filter(|port| {
                event == "listener_bound"
                    && port.bytes().all(|b| b.is_ascii_digit())
                    && port.parse::<u16>().is_ok_and(|port| port > 0)
            })
            .unwrap_or_default();
        (event, port)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{DataError, Parser, decode};

    #[test]
    fn tracing_fields_byte_messages_and_request_validation() -> Result<(), DataError> {
        let parser = Parser::new()?;
        let actor = "11111111-2222-4333-8444-555555555555";
        let request = format!(
            " INFO request{{actor_id=\"{actor}\" actor_kind=operator actor_id={actor}}}: HTTP request completed method=GET route=/api/v2/devices status=304 duration_us=833"
        );
        assert_eq!(decode(&json!(request.as_bytes()))?, request);
        let fields = parser.parse(&request)?;
        let http = parser.request(&fields)?;
        assert_eq!(http.as_ref().map(|row| row.actor), Some(actor));
        assert_eq!(http.as_ref().map(|row| row.duration), Some("833"));
        let duplicate = parser.parse(r#"actor_id="a" actor_id="a""#)?;
        assert_eq!(duplicate.field("actor_id"), Some("a"));
        assert!(parser.parse(r#"actor_id="a" actor_id="b""#).is_err());
        for invalid in [
            request.replace("/api/v2/devices", "/api/v2/devices/123"),
            request.replace("status=304", "status=600"),
            " INFO HTTP request completed method=GET route=/".to_owned(),
            request.replace("duration_us=833", "duration_us=-1"),
            request.replace("method=GET", "method=UNSAFE"),
            request.replace(" INFO ", " "),
            request.replace("actor_kind=operator", "actor_kind=device"),
        ] {
            assert!(parser.request(&parser.parse(&invalid)?).is_err());
        }
        let rejected = parser
            .parse(r#" WARN HTTP request rejected code="free text" cause="missing_cookie""#)?;
        let rejected = parser.request(&rejected)?;
        assert_eq!(rejected.as_ref().map(|row| row.code), Some(""));
        assert_eq!(
            rejected.as_ref().map(|row| row.cause),
            Some("missing_cookie")
        );
        Ok(())
    }
}
