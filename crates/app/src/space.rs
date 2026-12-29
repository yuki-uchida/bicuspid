//! What one entry of the sidebar knows: a live environment, or a file.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use cutover_core::{
    collect::{self, Change},
    config::Environment,
    doctor::Check,
    live::LiveState,
    map::Map,
    record::{Acknowledged, Record},
    recording::{Recorder, Recording},
    review::Review,
    tf::{self, Resource, progress::Progress},
    watch::Watch,
};
use jiff::Timestamp;

use crate::settings;

pub enum Load<T> {
    Idle,
    Busy,
    Failed(String),
    Ready(T),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Busy)
    }
}

impl<T> From<Result<T>> for Load<T> {
    fn from(result: Result<T>) -> Self {
        match result {
            Ok(value) => Self::Ready(value),
            Err(error) => Self::Failed(format!("{error:#}")),
        }
    }
}

pub enum Source {
    Cluster(Box<Environment>),
    File(Box<Playback>),
}

/// A recording, or a saved review, which is a recording of one moment.
pub struct Playback {
    pub states: Vec<LiveState>,
    /// The state on screen.
    pub at: usize,
    pub playing: bool,
    pub is_cut_short: bool,
    review: Option<collect::Snapshot>,
}

pub struct Space {
    /// Results of background work find their space by this.
    pub id: u64,
    pub title: String,
    pub detail: String,
    pub production: bool,
    pub source: Source,
    pub watch: Option<Watch>,
    /// Why the cluster cannot be read. `watch` still has the last good look.
    pub lost: Option<String>,
    /// Since when an answer is awaited.
    pub reading: Option<Instant>,
    pub read_at: Option<Instant>,
    pub draft: Draft,
    pub reviewed: Load<Box<Reviewed>>,
    pub infra: Load<Vec<Resource>>,
    pub progress: Progress,
    pub checks: Load<Vec<Check>>,
    pub follow: Option<Follow>,
}

/// A change that is being applied and recorded.
pub struct Follow {
    pub since: Timestamp,
    pub folder: PathBuf,
    pub tape: Tape,
}

pub enum Tape {
    Running(Recorder),
    Broken(String),
}

/// What the operator is about to review.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub kind: Kind,
    pub values: Vec<PathBuf>,
    /// Instead of the plan in the configuration.
    pub plan: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Upgrade,
    /// The `helm_release` of a Terraform plan, judged like an upgrade.
    Release,
    /// Everything a Terraform plan does to Google Cloud.
    Plan,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Upgrade, Self::Release, Self::Plan];

    pub fn label(self) -> &'static str {
        match self {
            Self::Upgrade => "Helm",
            Self::Release => "Terraform（リリースだけ）",
            Self::Plan => "Terraform（インフラ全体）",
        }
    }
}

pub enum Saved {
    Release(collect::Snapshot),
    Plan(tf::Snapshot),
}

impl Saved {
    fn review(&self) -> Review {
        match self {
            Self::Release(snapshot) => snapshot.review(),
            Self::Plan(snapshot) => snapshot.review(),
        }
    }

    pub fn json(&self) -> Result<String> {
        Ok(match self {
            Self::Release(snapshot) => serde_json::to_string(snapshot)?,
            Self::Plan(snapshot) => serde_json::to_string(snapshot)?,
        })
    }

    pub fn release(&self) -> Option<&collect::Snapshot> {
        match self {
            Self::Release(snapshot) => Some(snapshot),
            Self::Plan(_) => None,
        }
    }
}

pub struct Reviewed {
    pub saved: Saved,
    pub review: Review,
    /// The relays now and afterwards.
    pub maps: Option<(Option<Map>, Map)>,
    pub acknowledged: Acknowledged,
    pub record: Option<Record>,
    pub refused: Option<String>,
    /// Why this no longer describes what would be applied.
    pub stale: Option<String>,
}

impl Reviewed {
    pub fn new(saved: Saved) -> Box<Self> {
        Box::new(Self {
            review: saved.review(),
            maps: saved
                .release()
                .map(|snapshot| (snapshot.live.known().map(Map::now), Map::planned(snapshot))),
            saved,
            acknowledged: Acknowledged::default(),
            record: None,
            refused: None,
            stale: None,
        })
    }
}

/// How often the cluster is read while somebody watches it.
const WATCHING: Duration = Duration::from_secs(2);
const RESTING: Duration = Duration::from_secs(10);

impl Space {
    fn new(id: u64, title: String, detail: String, production: bool, source: Source) -> Self {
        let draft = match &source {
            Source::Cluster(environment) => Draft::of(environment),
            Source::File(_) => Draft {
                kind: Kind::Upgrade,
                values: Vec::new(),
                plan: None,
            },
        };
        Self {
            id,
            title,
            detail,
            production,
            source,
            watch: None,
            lost: None,
            reading: None,
            read_at: None,
            draft,
            reviewed: Load::Idle,
            infra: Load::Idle,
            progress: Progress::default(),
            checks: Load::Idle,
            follow: None,
        }
    }

    pub fn cluster(id: u64, environment: Environment) -> Self {
        Self::new(
            id,
            environment.title().to_owned(),
            format!("{} / {}", environment.context, environment.namespace),
            environment.production,
            Source::Cluster(Box::new(environment)),
        )
    }

    /// Opens a recording or a saved review.
    pub fn file(id: u64, title: String, text: &str) -> Result<Self> {
        let recording = Recording::parse(text).or_else(|error| {
            let snapshot = collect::Snapshot::parse(text).map_err(|_| error)?;
            let states = snapshot.live.known().cloned().into_iter().collect();
            anyhow::Ok(Recording {
                review: Some(snapshot),
                states,
                is_cut_short: false,
            })
        });
        let recording = match recording {
            Ok(recording) => recording,
            Err(_) => {
                let snapshot = tf::Snapshot::parse(text)
                    .context("Cutover の記録でも確認ファイルでもありません")?;
                let states = snapshot.live.known().cloned().into_iter().collect();
                let mut space = Self::replay(
                    id,
                    title,
                    Recording {
                        review: None,
                        states,
                        is_cut_short: false,
                    },
                );
                space.production = snapshot.production;
                space.detail = snapshot.title.clone();
                space.infra = Load::Ready(snapshot.plan.resources.clone());
                space.reviewed = Load::Ready(Reviewed::new(Saved::Plan(snapshot)));
                return Ok(space);
            }
        };
        Ok(Self::replay(id, title, recording))
    }

    fn replay(id: u64, title: String, recording: Recording) -> Self {
        let review = recording.review;
        let mut space = Self::new(
            id,
            title,
            review
                .as_ref()
                .map_or_else(String::new, |review| review.place.title.clone()),
            review
                .as_ref()
                .is_some_and(|review| review.place.production),
            Source::File(Box::new(Playback {
                states: recording.states,
                at: 0,
                playing: false,
                is_cut_short: recording.is_cut_short,
                review: review.clone(),
            })),
        );
        space.reviewed = review.map_or(Load::Idle, |review| {
            Load::Ready(Reviewed::new(Saved::Release(review)))
        });
        space.seek(0);
        space
    }

    pub fn environment(&self) -> Option<&Environment> {
        match &self.source {
            Source::Cluster(environment) => Some(environment),
            Source::File(_) => None,
        }
    }

    pub fn playback(&self) -> Option<&Playback> {
        match &self.source {
            Source::Cluster(_) => None,
            Source::File(playback) => Some(playback),
        }
    }

    pub fn live(&self) -> Option<&LiveState> {
        self.watch.as_ref().map(|watch| &watch.last)
    }

    pub fn is_due(&self, watching: bool) -> bool {
        let pause = if watching || self.follow.is_some() {
            WATCHING
        } else {
            RESTING
        };
        self.reading.is_none() && self.read_at.is_none_or(|at| at.elapsed() >= pause)
    }

    /// Takes the answer of the cluster, and tells what nobody should miss.
    pub fn take(&mut self, answer: Result<LiveState>) -> Option<&'static str> {
        self.reading = None;
        self.read_at = Some(Instant::now());
        let state = match answer {
            Ok(state) => state,
            Err(error) => {
                self.lost = Some(format!("{error:#}"));
                return None;
            }
        };
        self.lost = None;
        if let Load::Ready(reviewed) = &mut self.reviewed
            && let Some(snapshot) = reviewed.saved.release()
            // Once it is handed out, a new revision is the change itself.
            && reviewed.record.is_none()
        {
            reviewed.stale = snapshot.outdated(&state);
        }
        match &mut self.watch {
            Some(watch) => {
                let (ended, was) = (watch.finished_at, watch.is_finished());
                let eventful = !watch.push(state).is_empty();
                if let Some(follow) = &mut self.follow {
                    follow.add(&watch.last, eventful);
                }
                match (ended, watch.finished_at) {
                    (None, Some(_)) => {
                        Some("変更が終わりました。「ライブ」で結果を確かめてください")
                    }
                    (Some(_), _) if was && !watch.is_finished() => Some(
                        "変更が終わった後で、リレーの状態が変わりました。「ライブ」を見てください",
                    ),
                    _ => None,
                }
            }
            None => {
                self.watch = Some(Watch::new(state, None));
                None
            }
        }
    }

    /// What Terraform reports. While a change is followed, the log of an
    /// earlier apply says nothing about it.
    pub fn progress(&self) -> Option<&Progress> {
        let since = self.follow.as_ref().map(|follow| follow.since);
        Some(&self.progress).filter(|progress| {
            progress
                .last_at
                .is_some_and(|at| since.is_none_or(|since| at >= since))
        })
    }

    /// Shows the state `at` of a recording, with everything before it.
    pub fn seek(&mut self, at: usize) {
        let Source::File(playback) = &mut self.source else {
            return;
        };
        let mut states = playback.states.iter().take(at + 1).cloned();
        let Some(first) = states.next() else { return };
        let mut watch = Watch::new(first, playback.review.as_ref());
        for state in states {
            watch.push(state);
        }
        playback.at = at.min(playback.states.len() - 1);
        self.watch = Some(watch);
    }

    pub fn pause(&mut self) {
        if let Source::File(playback) = &mut self.source {
            playback.playing = false;
        }
    }

    pub fn toggle_playing(&mut self) {
        let Source::File(playback) = &mut self.source else {
            return;
        };
        playback.playing = !playback.playing;
        if playback.playing && playback.at + 1 == playback.states.len() {
            self.seek(0);
        }
    }

    /// One step of a recording that is playing. Tells whether anything moved.
    pub fn advance(&mut self) -> bool {
        let Source::File(playback) = &mut self.source else {
            return false;
        };
        if !playback.playing {
            return false;
        }
        match (playback.states.get(playback.at + 1), &mut self.watch) {
            (Some(state), Some(watch)) => {
                watch.push(state.clone());
                playback.at += 1;
            }
            _ => playback.playing = false,
        }
        true
    }

    /// Hands out the command, and records what happens from now on.
    pub fn approve(&mut self, reviewer: &str, records: &Path) {
        let Load::Ready(reviewed) = &mut self.reviewed else {
            return;
        };
        if matches!(self.source, Source::File(_)) {
            reviewed.refused = Some(
                "保存した確認からは適用できません。環境を選んで確認し直してください".to_owned(),
            );
            return;
        }
        if let Some(stale) = &reviewed.stale {
            reviewed.refused = Some(format!("{stale}。確認し直してください"));
            return;
        }
        let record =
            match cutover_core::record::approve(&reviewed.review, &reviewed.acknowledged, reviewer)
            {
                Ok(record) => record,
                Err(reason) => {
                    reviewed.refused = Some(reason);
                    return;
                }
            };
        let folder = records.join(format!(
            "{}-{}",
            record
                .reviewed_at
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y%m%d-%H%M%S"),
            reviewed.review.environment.replace(['/', '\\'], "-"),
        ));
        match Follow::begin(folder, reviewed, &record) {
            Ok(mut follow) => {
                if let Some(watch) = &mut self.watch {
                    watch.expect(reviewed.saved.release());
                    follow.add(&watch.last, true);
                }
                reviewed.refused = None;
                reviewed.record = Some(record);
                self.follow = Some(follow);
            }
            // Without a record nobody can tell later who accepted what.
            Err(error) => {
                reviewed.refused = Some(format!(
                    "記録を残せないため、コマンドを出しません。{error:#}"
                ))
            }
        }
    }

    pub fn change(&self) -> Result<Change> {
        let environment = self.environment().context("保存した確認です")?;
        match self.draft.kind {
            Kind::Upgrade => Ok(Change::Upgrade {
                chart: environment.chart.clone(),
                values: self.draft.values.clone(),
                set: Vec::new(),
            }),
            Kind::Release | Kind::Plan => {
                Change::from_plan(environment, self.draft.plan.as_deref())
            }
        }
    }
}

impl Draft {
    pub fn of(environment: &Environment) -> Self {
        Self {
            kind: Kind::Upgrade,
            values: environment.values.clone(),
            plan: None,
        }
    }
}

impl Follow {
    fn begin(folder: PathBuf, reviewed: &Reviewed, record: &Record) -> Result<Self> {
        settings::create_private_folder(&folder)?;
        settings::write_private(
            &folder.join("確認の記録.md"),
            &cutover_core::report::markdown(&reviewed.review, Some(record)),
        )?;
        settings::write_private(&folder.join("確認.json"), &reviewed.saved.json()?)?;
        let recorder =
            Recorder::create(&folder.join("適用中の動き.jsonl"), reviewed.saved.release())?;
        Ok(Self {
            since: record.reviewed_at,
            folder,
            tape: Tape::Running(recorder),
        })
    }

    /// A full disk must not stop the view that the operator needs right now.
    fn add(&mut self, state: &LiveState, eventful: bool) {
        if let Tape::Running(recorder) = &mut self.tape
            && let Err(error) = recorder.add(state, eventful)
        {
            self.tape = Tape::Broken(format!("{error:#}"));
        }
    }
}
