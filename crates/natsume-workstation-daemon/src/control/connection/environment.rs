use natsume_workstation_protocol::{generated::WorkstationEnvironment, valid_template_version};
use std::{
    fs::File,
    io::Read as _,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

// Keep one sample per connection so unchanged observations remain deduplicated.
pub(super) async fn sample() -> WorkstationEnvironment {
    let read = tokio::task::spawn_blocking(|| {
        read_template(Path::new("/usr/lib/natsume/home-templates/current/version"))
    });
    let template_version = tokio::time::timeout(Duration::from_millis(250), read)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    WorkstationEnvironment {
        client_version: env!("CARGO_PKG_VERSION").to_owned(),
        template_version,
        sampled_at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or_default(),
    }
}

fn read_template(path: &Path) -> Option<String> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut value = String::new();
    File::open(path)
        .ok()?
        .take(74)
        .read_to_string(&mut value)
        .ok()?;
    let value = value.strip_suffix('\n').unwrap_or(&value);
    valid_template_version(value).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_complete_template_identifiers_are_reported() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("fixture: {e}"));
        let marker = dir.path().join("version");
        assert_eq!(read_template(&marker), None);
        let valid = format!("sha256-{}", "a".repeat(64));
        for (raw, expected) in [
            (format!("{valid}\n"), Some(valid.clone())),
            (valid.to_uppercase(), None),
            (format!("{valid}\nextra"), None),
            ("unknown".to_owned(), None),
        ] {
            std::fs::write(&marker, raw).unwrap_or_else(|e| panic!("marker: {e}"));
            assert_eq!(read_template(&marker), expected);
        }
    }
}
