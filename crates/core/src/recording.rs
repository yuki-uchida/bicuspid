//! A watched change on disk, to look at it again later or to practise without a
//! cluster. One JSON value per line: the review, then every look at the cluster, with
//! marks for what no look can show.

use std::{
    collections::BTreeMap,
    fs::{File, TryLockError},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    collect::Snapshot,
    live::LiveState,
    watch::{Gap, Watch},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub review: Option<Snapshot>,
    /// Never empty, oldest first.
    pub states: Vec<LiveState>,
    /// The time before a state, by its index, in which nobody looked.
    pub gaps: BTreeMap<usize, Gap>,
    /// Why it ends. `None` when Bicuspid stopped in the middle, or when a line
    /// cannot be read, and what follows it neither.
    pub ended: Option<String>,
}

/// A line that is no state. It starts with the name of the variant.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mark {
    Gap(Gap),
    Ended(String),
}

const ENDED: &[u8] = b"{\"ended\":";

impl Recording {
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        let review = lines.next().context("記録が空です")?;
        let mut recording = Self {
            review: serde_json::from_str(review).context("Bicuspid の記録として読めません")?,
            states: Vec::new(),
            gaps: BTreeMap::new(),
            ended: None,
        };
        for line in lines {
            match serde_json::from_str(line) {
                Ok(Mark::Gap(gap)) => {
                    recording.gaps.entry(recording.states.len()).or_insert(gap);
                }
                Ok(Mark::Ended(reason)) => {
                    recording.ended = Some(reason);
                    break;
                }
                Err(_) => match serde_json::from_str(line) {
                    Ok(state) => recording.states.push(state),
                    // The last line is cut off when the watch was killed.
                    Err(_) => break,
                },
            }
        }
        ensure!(
            !recording.states.is_empty(),
            "記録にクラスタの状態が入っていません"
        );
        Ok(recording)
    }

    /// What somebody knew who had watched it all.
    pub fn watch(&self) -> Option<Watch> {
        let mut watch = Watch::new(self.states.first()?.clone(), self.review.as_ref());
        for at in 1..self.states.len() {
            self.show(&mut watch, at);
        }
        Some(watch)
    }

    /// Moves a watch on to the state `at`.
    pub fn show(&self, watch: &mut Watch, at: usize) {
        if let Some(gap) = self.gaps.get(&at) {
            watch.lose(gap.clone());
        }
        if let Some(state) = self.states.get(at) {
            watch.push(state.clone());
        }
    }
}

/// The file of the recording in the folder of an approved change.
pub const FILE_NAME: &str = "適用中の動き.jsonl";

/// The recording in this folder has no end, and nobody is writing it.
pub fn is_unfinished(folder: &Path) -> bool {
    let tail = || -> std::io::Result<Vec<u8>> {
        let mut file = File::open(folder.join(FILE_NAME))?;
        if matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)) {
            return Ok(ENDED.to_vec());
        }
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(4096)))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        Ok(tail)
    };
    tail().is_ok_and(|tail| {
        let end = tail.trim_ascii_end();
        let line = end.rsplit(|byte| *byte == b'\n').next().unwrap_or(end);
        !line.starts_with(ENDED)
    })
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
        let mut recorder = Self::on(file)?;
        recorder.line(&review)?;
        Ok(recorder)
    }

    /// Goes on with the recording of a watch that Bicuspid did not end.
    pub fn resume(folder: &Path) -> Result<(Self, Recording)> {
        let (recorder, text) = Self::reopen(folder)?;
        Ok((recorder, Recording::parse(&text)?))
    }

    /// Ends the recording of a watch that Bicuspid did not end.
    pub fn close(folder: &Path, reason: &str) -> Result<()> {
        Self::reopen(folder)?.0.finish(reason)
    }

    fn reopen(folder: &Path) -> Result<(Self, String)> {
        let path = folder.join(FILE_NAME);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("{} を開けません", path.display()))?;
        let mut recorder = Self::on(file)?;
        let mut bytes = Vec::new();
        recorder.file.read_to_end(&mut bytes)?;
        // Without the line it stopped in the middle of.
        let whole = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        bytes.truncate(whole);
        recorder.file.set_len(whole as u64)?;
        Ok((
            recorder,
            String::from_utf8(bytes).context("記録を読めません")?,
        ))
    }

    fn on(file: File) -> Result<Self> {
        // A disk that knows no locks has to do without.
        if matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
            bail!("別の Bicuspid が、この記録に書いています");
        }
        Ok(Self {
            file,
            skipped: None,
            last: None,
        })
    }

    pub fn lose(&mut self, gap: &Gap) -> Result<()> {
        self.write_skipped()?;
        self.line(&Mark::Gap(gap.clone()))
    }

    /// Without this, the recording says that Bicuspid stopped in the middle.
    pub fn finish(mut self, reason: &str) -> Result<()> {
        self.write_skipped()?;
        self.line(&Mark::Ended(reason.to_owned()))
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
