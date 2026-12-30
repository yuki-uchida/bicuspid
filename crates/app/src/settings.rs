//! What Bicuspid remembers on this machine. Everything a team shares is in
//! `bicuspid.toml` instead.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::stage::Look;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub config: Option<PathBuf>,
    pub reviewer: String,
    pub look: Look,
    /// Nothing in the pictures moves.
    pub still: bool,
}

/// Where Bicuspid keeps its own files.
#[derive(Debug, Clone)]
pub struct Home(PathBuf);

impl Home {
    pub fn discover() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self(if cfg!(target_os = "macos") {
            home.join("Library/Application Support/Bicuspid")
        } else {
            std::env::var_os("XDG_DATA_HOME")
                .map_or_else(|| home.join(".local/share"), PathBuf::from)
                .join("bicuspid")
        })
    }

    #[cfg(test)]
    pub fn at(path: &Path) -> Self {
        Self(path.to_owned())
    }

    pub fn records(&self) -> PathBuf {
        self.0.join("records")
    }

    fn file(&self) -> PathBuf {
        self.0.join("settings.json")
    }

    /// A file that is missing or damaged only costs the operator a few clicks.
    pub fn load(&self) -> Settings {
        std::fs::read_to_string(self.file())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, settings: &Settings) -> Result<()> {
        create_private_folder(&self.0)?;
        write_private(&self.file(), &serde_json::to_string_pretty(settings)?)
    }
}

pub fn create_private_folder(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("{} を作れません", path.display()))
}

/// Reviews hold no secret, but the shape of a production cluster is not for
/// every user of this machine.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .with_context(|| format!("{} に保存できません", path.display()))
}

/// Whether macOS is set to show less motion. gpui does not ask.
pub fn system_is_still() -> bool {
    cfg!(target_os = "macos")
        && std::process::Command::new("/usr/bin/defaults")
            .args(["read", "com.apple.universalaccess", "reduceMotion"])
            .output()
            .is_ok_and(|answer| answer.stdout.trim_ascii() == b"1")
}
