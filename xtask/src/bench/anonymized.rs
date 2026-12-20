//! Collect sensitive values independently of the extractor and only report hit counts.

use std::{borrow::Cow, cmp::Reverse, collections::HashSet, fmt, fs, net::IpAddr, path::Path};

use regex::Regex;
use serde::{
    Deserializer as _,
    de::{MapAccess, Visitor},
};
use serde_json::Value;

use super::{DataError, InvalidSnafu, Ordered, io};

const JOURNAL_KEYS: [&str; 8] = [
    "_HOSTNAME",
    "_MACHINE_ID",
    "_BOOT_ID",
    "_STREAM_ID",
    "_SYSTEMD_INVOCATION_ID",
    "INVOCATION_ID",
    "__CURSOR",
    "__SEQNUM_ID",
];

// First encounter determines the order of categories in the leak report. Retain
// the input order of metadata fields even when serde_json maps are sorted.
struct JournalFields;

impl<'de> Visitor<'de> for JournalFields {
    type Value = Vec<(String, Value)>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a journal record")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut fields = Vec::new();
        while let Some(entry) = map.next_entry()? {
            fields.push(entry);
        }
        Ok(fields)
    }
}

struct Patterns {
    actor: Regex,
    organization: Regex,
    path: Regex,
    ipv6: Regex,
    address: Regex,
    listen: Regex,
}

impl Patterns {
    fn new() -> Result<Self, DataError> {
        Ok(Self {
            actor: Regex::new(r#"(?-u:\b)actor_id="?([0-9a-fA-F-]{32,36})"#)?,
            organization: Regex::new(r#"(?-u:\b)organization_id=(?:"[0-9]+"|[0-9]+)"#)?,
            path: Regex::new(r#"(?:[A-Za-z]:[\\/]|/)(?:[^\s"\x00,;<>\uFEFF]|\x85)*"#)?,
            ipv6: Regex::new(r"[0-9a-fA-F:]+:[0-9a-fA-F:]+")?,
            address: Regex::new(r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}|\[([0-9a-fA-F:]+)\]")?,
            listen: Regex::new(
                r#"(?-u:\b)listen_address="?(\[[^\]]+\]|(?:[^\s":\uFEFF]|\x85)+):[0-9]+"#,
            )?,
        })
    }
}

#[derive(Default)]
struct Inventory {
    values: Vec<(&'static str, HashSet<String>)>,
    cursors: HashSet<String>,
}

impl Inventory {
    fn add(&mut self, kind: &'static str, value: &str) {
        if let Some((_, values)) = self.values.iter_mut().find(|(name, _)| *name == kind) {
            if !values.contains(value) {
                values.insert(value.to_owned());
            }
        } else {
            self.values.push((kind, HashSet::from([value.to_owned()])));
        }
    }

    fn inspect(&mut self, patterns: &Patterns, value: &str) {
        if !value.is_ascii() {
            for ch in value.chars().filter(|ch| !ch.is_ascii()) {
                self.add("non_ascii", ch.encode_utf8(&mut [0; 4]));
            }
        }
        if value.contains(['/', '\\']) {
            for matched in patterns.path.find_iter(value) {
                let path = matched.as_str().trim_end_matches(['.', ')', ':']);
                if !path.starts_with("/api/") && !path.trim_matches('/').is_empty() {
                    self.add("filesystem_path", path);
                }
            }
        }
        if value.matches(':').nth(1).is_some() {
            for address in patterns.ipv6.find_iter(value) {
                if address.as_str().parse::<IpAddr>().is_ok() {
                    self.add("ip_address", address.as_str());
                }
            }
        }
        if value.contains(['.', '[']) {
            for capture in patterns.address.captures_iter(value) {
                if let Some(address) = capture.get(1) {
                    if address.as_str().parse::<IpAddr>().is_ok() {
                        self.add("ip_address", address.as_str());
                    }
                } else if let Some(address) = capture.get(0) {
                    let adjacent =
                        |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.');
                    if !value.as_bytes()[..address.start()]
                        .last()
                        .is_some_and(adjacent)
                        && !value.as_bytes().get(address.end()).is_some_and(adjacent)
                        && address.as_str().parse::<IpAddr>().is_ok()
                    {
                        self.add("ip_address", address.as_str());
                    }
                }
            }
        }
    }

    fn record(&mut self, patterns: &Patterns, line: &str) -> Result<(), DataError> {
        let mut input = serde_json::Deserializer::from_str(line);
        let mut fields = input.deserialize_map(JournalFields)?;
        input.end()?;
        for key in JOURNAL_KEYS {
            let Some((_, value)) = fields.iter().find(|(name, _)| name == key) else {
                continue;
            };
            if value.is_null() || value == false || value == 0 || value == "" {
                continue;
            }
            let value = string(value)?;
            if key == "__CURSOR" {
                self.cursors.insert(value.to_string());
                for part in value.split(';') {
                    if !self.cursors.contains(part) {
                        self.cursors.insert(part.to_owned());
                    }
                }
            } else {
                self.add(key, &value);
            }
        }

        let message = fields
            .iter_mut()
            .find(|(key, _)| key == "MESSAGE")
            .map(|(_, value)| value.take())
            .unwrap_or_default();
        let text = match message {
            Value::String(text) => text,
            Value::Null => String::new(),
            Value::Array(bytes) => io::decode_bytes(&bytes),
            _ => {
                return InvalidSnafu {
                    reason: "Invalid journal message",
                }
                .fail();
            }
        };
        for actor in patterns.actor.captures_iter(&text) {
            self.add("actor_id", &actor[1]);
        }
        for org in patterns.organization.find_iter(&text) {
            self.add("organization_id", org.as_str());
        }
        self.inspect(patterns, &text);
        for (key, value) in &fields {
            if key != "MESSAGE" {
                self.inspect(patterns, &string(value)?);
            }
        }
        for host in patterns.listen.captures_iter(&text) {
            self.add("listen_host", host[1].trim_matches(['[', ']']));
        }
        Ok(())
    }
}

fn string(value: &Value) -> Result<Cow<'_, str>, DataError> {
    let text = match value {
        Value::String(value) => return Ok(Cow::Borrowed(value)),
        Value::Object(_) => return Ok(Cow::Borrowed("[object Object]")),
        Value::Array(values) => {
            let mut result = String::new();
            for (index, item) in values.iter().enumerate() {
                if index > 0 {
                    result.push(',');
                }
                if !item.is_null() {
                    result.push_str(&string(item)?);
                }
            }
            result
        }
        _ => serde_json_canonicalizer::to_string(value)?,
    };
    Ok(Cow::Owned(text))
}

struct Scanner {
    patterns: Vec<(&'static str, Regex)>,
    cursors: HashSet<String>,
    token: Regex,
    cursor_part: Regex,
    escape: Regex,
    hits: Ordered<u64>,
}

impl Scanner {
    fn new(inventory: Inventory) -> Result<Self, DataError> {
        let mut patterns = Vec::new();
        for (kind, values) in inventory.values {
            let mut values: Vec<_> = values.into_iter().collect();
            values.sort_unstable_by_key(|value| Reverse(value.encode_utf16().count()));
            let pattern = values
                .iter()
                .map(|value| regex::escape(value))
                .collect::<Vec<_>>()
                .join("|");
            patterns.push((kind, Regex::new(&pattern)?));
        }
        Ok(Self {
            patterns,
            cursors: inventory.cursors,
            token: Regex::new(r"[A-Za-z0-9_./:;=\\%+@~-]+")?,
            cursor_part: Regex::new(r"[a-z]=[A-Za-z0-9]+")?,
            escape: Regex::new(r"\\u([0-9a-fA-F]{4})")?,
            hits: Ordered::default(),
        })
    }

    fn unescape(&self, line: &str) -> Result<String, DataError> {
        let mut decoded = Vec::new();
        let mut end = 0;
        for escape in self.escape.find_iter(line) {
            decoded.extend(line[end..escape.start()].encode_utf16());
            decoded.push(u16::from_str_radix(&escape.as_str()[2..], 16)?);
            end = escape.end();
        }
        decoded.extend(line[end..].encode_utf16());
        Ok(String::from_utf16_lossy(&decoded).replace("\\\\", "\\"))
    }

    fn cursor_hits(&self, line: &str) -> usize {
        let mut hits = HashSet::new();
        let mut check = |candidate| {
            if self.cursors.contains(candidate) {
                hits.insert(candidate);
            }
        };
        for matched in self.token.find_iter(line) {
            let token = matched.as_str().trim_matches('.');
            check(token);
            for part in token.split([';', '=']).filter(|part| !part.is_empty()) {
                check(part.trim_matches('.'));
            }
            if let Some((host, _)) = token.rsplit_once(':') {
                check(host.trim_matches(['[', ']']));
            }
        }
        for candidate in self.cursor_part.find_iter(line) {
            check(candidate.as_str());
        }
        hits.len()
    }

    fn scan(&mut self, line: &str) -> Result<(), DataError> {
        let decoded;
        let line = if line.contains('\\') {
            decoded = self.unescape(line)?;
            &decoded
        } else {
            line
        };
        for (kind, pattern) in &self.patterns {
            let count = pattern.find_iter(line).count();
            if count > 0 {
                self.hits.increment(kind, count as u64);
            }
        }
        if !self.cursors.is_empty() {
            let count = self.cursor_hits(line);
            if count > 0 {
                self.hits.increment("__CURSOR", count as u64);
            }
        }
        Ok(())
    }

    fn directory(&mut self, directory: &Path) -> Result<(), DataError> {
        let mut entries = fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_cached_key(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .encode_utf16()
                .collect::<Vec<_>>()
        });
        for entry in entries {
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                self.directory(&path)?;
            } else if kind.is_file() {
                io::lines(&path, io::gzip(&path), |line| self.scan(line))?;
            }
        }
        Ok(())
    }
}

pub(super) fn check(raw: &Path, dataset: &Path) -> Result<Ordered<u64>, DataError> {
    let patterns = Patterns::new()?;
    let mut inventory = Inventory::default();
    io::lines(raw, false, |line| inventory.record(&patterns, line))?;
    let mut scanner = Scanner::new(inventory)?;
    scanner.directory(dataset)?;
    Ok(scanner.hits)
}
