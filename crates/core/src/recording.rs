//! A watched change on disk, to look at it again later or to practise without a
//! cluster. One JSON value per line: the review, then every look at the cluster.

use std::{fs::File, io::Write, path::Path};

use anyhow::{Context, Result, ensure};
use jiff::Timestamp;

use crate::{collect::Snapshot, live::LiveState};

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub review: Option<Snapshot>,
    /// Never empty, oldest first.
    pub states: Vec<LiveState>,
    /// The end is missing: a line cannot be read, and what follows it neither.
    pub is_cut_short: bool,
}

impl Recording {
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        let review = lines.next().context("記録が空です")?;
        let review: Option<Snapshot> =
            serde_json::from_str(review).context("Cutover の記録として読めません")?;
        // The last line is cut off when the watch was killed.
        let mut is_cut_short = false;
        let states: Vec<LiveState> = lines
            .map_while(|line| {
                let state = serde_json::from_str(line).ok();
                is_cut_short = state.is_none();
                state
            })
            .collect();
        ensure!(!states.is_empty(), "記録にクラスタの状態が入っていません");
        Ok(Self {
            review,
            states,
            is_cut_short,
        })
    }
}

/// Writes every look for a minute after something happened, and then fewer and
/// fewer. A watch that nobody ends grows by some megabytes a day, not by one a
/// minute.
pub struct Recorder {
    file: File,
    /// The last look, when it was left out.
    skipped: Option<Box<LiveState>>,
    /// When a look was written, and when something happened.
    last: Option<(Timestamp, Timestamp)>,
}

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
        let mut recorder = Self {
            file,
            skipped: None,
            last: None,
        };
        recorder.line(&review)?;
        Ok(recorder)
    }

    /// `eventful` is whether anything happened since the last look.
    pub fn add(&mut self, state: &LiveState, eventful: bool) -> Result<()> {
        let now = state.taken_at;
        let (written, happened) = match self.last {
            Some((written, happened)) if !eventful => (written, happened),
            // What it looked like right before says what happened to the clients.
            _ => {
                self.write_skipped()?;
                (now, now)
            }
        };
        let pause = now.duration_since(written).as_secs();
        if pause > 0 && pause * 30 < now.duration_since(happened).as_secs() {
            self.skipped = Some(Box::new(state.clone()));
            return Ok(());
        }
        self.skipped = None;
        self.last = Some((now, happened));
        self.line(state)
    }

    fn write_skipped(&mut self) -> Result<()> {
        match self.skipped.take() {
            Some(state) => self.line(&*state),
            None => Ok(()),
        }
    }

    fn line(&mut self, value: &impl serde::Serialize) -> Result<()> {
        let mut text = serde_json::to_string(value)?;
        text.push('\n');
        self.file
            .write_all(text.as_bytes())
            .context("記録に書けません")
    }
}

/// A recording ends with the last look, whatever ended the watch.
impl Drop for Recorder {
    fn drop(&mut self) {
        self.write_skipped().ok();
    }
}
