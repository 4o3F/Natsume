//! Shared building blocks for Natsume workspace tasks.

use std::{borrow::Cow, env, ffi::OsStr, path::PathBuf};

pub mod assets;
pub mod build;
pub mod native_deps;
pub mod package;
pub mod prepare;
pub mod process;
pub mod readiness;
pub mod release;
pub mod targets;

/// Repository paths shared by build tasks.
#[derive(Debug)]
pub struct Workspace {
    pub root: PathBuf,
}

impl Workspace {
    /// Uses the parent of the xtask crate unless `NATSUME_XTASK_ROOT` overrides it.
    #[must_use]
    pub fn discover() -> Self {
        let root = env::var_os("NATSUME_XTASK_ROOT").map_or_else(
            || {
                let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                path.pop();
                path
            },
            PathBuf::from,
        );
        Self { root }
    }

    /// Download cache and preparation markers.
    #[must_use]
    pub fn work(&self) -> PathBuf {
        self.root.join("target/build")
    }

    /// Typesetting tools and fonts for the `DOMjudge` print wrapper.
    #[must_use]
    pub fn runtime(&self) -> PathBuf {
        self.root.join("target/print-domjudge/runtime")
    }
}

fn display_value(value: &OsStr) -> Cow<'_, str> {
    let text = value.to_string_lossy();
    if text.chars().any(char::is_control) {
        return Cow::Owned(text.escape_debug().to_string());
    }
    text
}

#[cfg(test)]
mod tests;
