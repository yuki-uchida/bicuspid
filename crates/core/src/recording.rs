//! A watched change on disk, to look at it again later or to practise without a
//! cluster. One JSON value per line: the review, then every look at the cluster.

use std::{fs::File, io::Write, path::Path};

use anyhow::{Context, Result, ensure};

use crate::{collect::Snapshot, live::LiveState};

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub review: Option<Snapshot>,
    /// Never empty, oldest first.
    pub states: Vec<LiveState>,
}

impl Recording {
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        let review = lines.next().context("記録が空です")?;
        let review: Option<Snapshot> =
            serde_json::from_str(review).context("Cutover の記録として読めません")?;
        // The last line is cut off when the watch was killed.
        let states: Vec<LiveState> = lines
            .map_while(|line| serde_json::from_str(line).ok())
            .collect();
        ensure!(!states.is_empty(), "記録にクラスタの状態が入っていません");
        Ok(Self { review, states })
    }
}

pub struct Recorder(File);

impl Recorder {
    /// Refuses to overwrite: a recording may be the only trace of an incident.
    pub fn create(path: &Path, review: Option<&Snapshot>) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .with_context(|| {
                format!(
                    "{} に記録できません（すでにあるファイルには書きません）",
                    path.display()
                )
            })?;
        let mut recorder = Self(file);
        recorder.line(&review)?;
        Ok(recorder)
    }

    pub fn add(&mut self, state: &LiveState) -> Result<()> {
        self.line(state)
    }

    fn line(&mut self, value: &impl serde::Serialize) -> Result<()> {
        let mut text = serde_json::to_string(value)?;
        text.push('\n');
        self.0
            .write_all(text.as_bytes())
            .context("記録に書けません")
    }
}
