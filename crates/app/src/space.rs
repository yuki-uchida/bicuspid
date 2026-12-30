//! What one entry of the sidebar knows: a live environment, or a file.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use bicuspid_core::{
    collect::{self, Change},
    config::Environment,
    doctor::Check,
    live::LiveState,
    phase::Phase,
    record::{Acknowledged, Record},
    recording::{self, Recorder, Recording},
    review::{Review, Tool},
    scene::{Beat, When, story},
    tf::{
        self, Resource,
        estate::{Site, estate},
        progress::{Outcome, Progress},
    },
    watch::{Gap, Watch},
};
use jiff::Timestamp;

use crate::{draw::Tints, settings};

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

/// What Terraform manages, as a list and as a picture.
pub struct Infra {
    pub resources: Vec<Resource>,
    pub sites: Vec<Site>,
}

impl Infra {
    pub fn new(resources: Vec<Resource>) -> Self {
        Self {
            sites: estate(&resources, &[]),
            resources,
        }
    }
}

pub enum Source {
    Cluster(Box<Environment>),
    File(Box<Playback>),
}

/// A recording, or a saved review, which is a recording of one moment.
pub struct Playback {
    pub recording: Recording,
    /// The state on screen.
    pub at: usize,
    pub playing: bool,
    /// For how many more steps the state on screen stays while it plays.
    hold: u8,
    /// The watch at every `STRIDE`th state seen so far, so that a step back
    /// does not start all over.
    marks: Vec<Watch>,
}

const STRIDE: usize = 50;
/// When something happens, an eye needs time to follow it.
const HOLD: u8 = 3;

impl Playback {
    pub fn length(&self) -> usize {
        self.recording.states.len()
    }

    /// Moves `watch` on to the state `at`, which follows the one it is at.
    fn show(&mut self, watch: &mut Watch, at: usize) {
        self.recording.show(watch, at);
        if at == self.marks.len() * STRIDE {
            self.marks.push(watch.clone());
        }
    }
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
    pub tints: Tints,
    pub reviewed: Load<Box<Reviewed>>,
    pub infra: Load<Infra>,
    pub progress: Progress,
    pub checks: Load<Vec<Check>>,
    pub follow: Option<Follow>,
    /// The change `watch` is about, whatever is reviewed next.
    pub watched: Option<Watched>,
    /// The folder of a change whose watch ended with Bicuspid.
    pub unfinished: Option<PathBuf>,
    /// Terraform logs from before that are about something else.
    opened_at: Timestamp,
}

/// What the review said about how the change goes on.
#[derive(Clone, Copy)]
pub struct Watched {
    pub tool: Tool,
    pub way_back: Option<&'static str>,
    /// Only the first half of a cutover leads to something else.
    pub next: Option<&'static str>,
}

impl Watched {
    fn of(reviewed: &Reviewed) -> Self {
        let phase = reviewed
            .saved
            .release()
            .map(|snapshot| snapshot.assess().phase);
        Self {
            tool: reviewed.review.tool,
            way_back: reviewed.review.way_back,
            next: phase
                .filter(|phase| matches!(phase, Phase::Prepare { .. }))
                .map(|phase| phase.next_step()),
        }
    }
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
    pub review: Arc<Review>,
    /// The change moment by moment, unless it is about something else than a
    /// release.
    pub beats: Vec<Beat>,
    /// The same for the resources of a Terraform plan.
    pub sites: Vec<Site>,
    pub acknowledged: Acknowledged,
    pub record: Option<Record>,
    pub refused: Option<String>,
    /// Why this no longer describes what would be applied.
    pub stale: Option<String>,
    /// The operator knows that this ends the watch of another change.
    pub replaces: bool,
}

impl Reviewed {
    pub fn new(saved: Saved) -> Box<Self> {
        Box::new(Self {
            review: Arc::new(saved.review()),
            beats: saved.release().map(story).unwrap_or_default(),
            sites: match &saved {
                Saved::Plan(snapshot) => estate(&snapshot.plan.resources, &snapshot.plan.changes),
                Saved::Release(_) => Vec::new(),
            },
            saved,
            acknowledged: Acknowledged::default(),
            record: None,
            refused: None,
            stale: None,
            replaces: false,
        })
    }
}

impl Reviewed {
    /// What to look at first: the change itself.
    pub fn first_beat(&self) -> usize {
        self.beats
            .iter()
            .position(|beat| beat.when == When::Difference)
            .unwrap_or(0)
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
            tints: Tints::default(),
            reviewed: Load::Idle,
            infra: Load::Idle,
            progress: Progress::default(),
            checks: Load::Idle,
            follow: None,
            watched: None,
            unfinished: None,
            opened_at: Timestamp::now(),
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
                gaps: Default::default(),
                ended: Some(String::new()),
            })
        });
        let recording = match recording {
            Ok(recording) => recording,
            Err(_) => {
                let snapshot = tf::Snapshot::parse(text)
                    .context("Bicuspid の記録でも確認ファイルでもありません")?;
                let states = snapshot.live.known().cloned().into_iter().collect();
                let mut space = Self::replay(
                    id,
                    title,
                    Recording {
                        review: None,
                        states,
                        gaps: Default::default(),
                        ended: Some(String::new()),
                    },
                );
                space.production = snapshot.production;
                space.detail = snapshot.title.clone();
                space.infra = Load::Ready(Infra::new(snapshot.plan.resources.clone()));
                space.show(Reviewed::new(Saved::Plan(snapshot)));
                return Ok(space);
            }
        };
        Ok(Self::replay(id, title, recording))
    }

    fn replay(id: u64, title: String, recording: Recording) -> Self {
        let review = recording.review.clone();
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
                recording,
                at: 0,
                playing: false,
                hold: 0,
                marks: Vec::new(),
            })),
        );
        if let Some(review) = review {
            space.show(Reviewed::new(Saved::Release(review)));
        }
        space.seek(0);
        space
    }

    /// A review from a file, which is also what the watch is about.
    fn show(&mut self, reviewed: Box<Reviewed>) {
        self.watched = Some(Watched::of(&reviewed));
        self.reviewed = Load::Ready(reviewed);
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

    fn lose(&mut self, gap: Gap) {
        if let Some(follow) = &mut self.follow {
            follow.write(|recorder| recorder.lose(&gap));
        }
        if let Some(watch) = &mut self.watch {
            watch.lose(gap);
        }
    }

    /// Takes the answer of the cluster, and tells what nobody should miss.
    /// `changed` is about the inputs of the review on 変更.
    pub fn take(
        &mut self,
        answer: Result<LiveState>,
        changed: Option<String>,
    ) -> Option<&'static str> {
        self.reading = None;
        self.read_at = Some(Instant::now());
        let state = match answer {
            Ok(state) => state,
            Err(error) => {
                let reason = format!("{error:#}");
                if self.lost.is_none()
                    && let Some(watch) = &self.watch
                {
                    self.lose(Gap {
                        since: watch.last.taken_at,
                        reason: reason.clone(),
                    });
                }
                self.lost = Some(reason);
                return None;
            }
        };
        self.lost = None;
        let pause = if self.follow.is_some() {
            WATCHING
        } else {
            RESTING
        };
        if let Some(gap) = self
            .watch
            .as_ref()
            .and_then(|watch| watch.missed(state.taken_at, pause.as_secs().cast_signed()))
        {
            self.lose(gap);
        }
        let news = self.look(state);
        self.note_stale(changed);
        news
    }

    fn note_stale(&mut self, changed: Option<String>) {
        let (Load::Ready(reviewed), Some(watch)) = (&mut self.reviewed, &self.watch) else {
            return;
        };
        let outdated = reviewed
            .saved
            .release()
            .and_then(|snapshot| snapshot.outdated(&watch.last));
        reviewed.stale = match (&reviewed.record, outdated) {
            (None, outdated) => outdated.or(changed),
            // Once it is handed out, a new revision is the change itself,
            // unless somebody else was faster.
            (Some(_), Some(_)) => (watch.is_as_reviewed() == Some(false))
                .then(|| "確認した変更と違うものが適用されました".to_owned()),
            (Some(_), None) => changed,
        };
    }

    fn look(&mut self, state: LiveState) -> Option<&'static str> {
        match &mut self.watch {
            Some(watch) => {
                let (ended, was) = (watch.finished_at, watch.is_finished());
                let eventful = !watch.push(state).is_empty();
                if let Some(follow) = &mut self.follow {
                    follow.write(|recorder| recorder.add(&watch.last, eventful));
                }
                match (ended, watch.finished_at) {
                    (None, Some(_)) => {
                        Some("変更が終わりました。「ライブ」で結果を確かめてください")
                    }
                    (Some(_), _) if was && !watch.is_finished() => Some(
                        "変更が終わった後で、Pod の状態が変わりました。「ライブ」を見てください",
                    ),
                    _ => None,
                }
            }
            None => {
                // The cluster could not be read before the change was approved.
                let review = self
                    .follow
                    .as_mut()
                    .and(self.reviewed.ready())
                    .and_then(|reviewed| reviewed.saved.release());
                let watch = Watch::new(state, review);
                if let Some(follow) = &mut self.follow {
                    follow.write(|recorder| recorder.add(&watch.last, true));
                }
                self.watch = Some(watch);
                None
            }
        }
    }

    /// Whether the change that is being watched still has something to come.
    fn is_under_way(&self) -> bool {
        let is_finished = match &self.watch {
            Some(watch) if watch.has_review() => watch.is_finished(),
            _ => self
                .progress()
                .is_some_and(|progress| progress.outcome == Outcome::Done),
        };
        self.follow.is_some() && !is_finished
    }

    pub fn stop_following(&mut self, reason: &str) {
        if let Some(Follow {
            tape: Tape::Running(recorder),
            ..
        }) = self.follow.take()
        {
            // What was seen is on the disk already.
            recorder.finish(reason).ok();
        }
    }

    /// Goes on with the watch that ended with Bicuspid.
    pub fn resume(&mut self, resumed: Resumed) {
        let Resumed {
            follow,
            watch,
            saved,
        } = resumed;
        self.watch = Some(watch);
        self.follow = Some(follow);
        self.show(Reviewed::new(saved));
        self.unfinished = None;
        self.lost = None;
        self.read_at = None;
    }

    /// What Terraform reports. The log of an apply from before the change, or
    /// from before Bicuspid was opened, says nothing about now.
    pub fn progress(&self) -> Option<&Progress> {
        let since = self
            .follow
            .as_ref()
            .map_or(self.opened_at, |follow| follow.since);
        Some(&self.progress).filter(|progress| progress.last_at.is_some_and(|at| at >= since))
    }

    /// Shows the state `at` of a recording, with everything before it.
    pub fn seek(&mut self, at: usize) {
        let Source::File(playback) = &mut self.source else {
            return;
        };
        let recording = &playback.recording;
        let Some(first) = recording.states.first() else {
            return;
        };
        if playback.marks.is_empty() {
            let watch = Watch::new(first.clone(), recording.review.as_ref());
            playback.marks.push(watch);
        }
        let at = at.min(playback.length() - 1);
        let mark = (at / STRIDE).min(playback.marks.len() - 1);
        let mut watch = playback.marks[mark].clone();
        for at in mark * STRIDE + 1..=at {
            playback.show(&mut watch, at);
        }
        playback.at = at;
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
        playback.hold = 0;
        if playback.playing && playback.at + 1 == playback.length() {
            self.seek(0);
        }
    }

    /// One step of a recording that is playing.
    pub fn advance(&mut self) {
        let Source::File(playback) = &mut self.source else {
            return;
        };
        if !playback.playing {
            return;
        }
        if playback.hold > 0 {
            playback.hold -= 1;
            return;
        }
        let next = playback.at + 1;
        match &mut self.watch {
            Some(watch) if next < playback.length() => {
                let told = watch.events.len();
                playback.show(watch, next);
                playback.at = next;
                if watch.events.len() > told {
                    playback.hold = HOLD;
                }
            }
            _ => playback.playing = false,
        }
    }

    /// Hands out the command, and records what happens from now on.
    pub fn approve(&mut self, reviewer: &str, records: &Path) {
        let under_way = self.is_under_way();
        let Load::Ready(reviewed) = &mut self.reviewed else {
            return;
        };
        if let Some(stale) = &reviewed.stale {
            reviewed.refused = Some(format!("{stale}。確認し直してください"));
            return;
        }
        // Before `approve` compares them with what was reviewed.
        let sums = collect::checksums(&reviewed.review.inputs);
        let mut record = match bicuspid_core::record::approve(
            &reviewed.review,
            &reviewed.acknowledged,
            reviewer,
        ) {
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
                .strftime(STAMP),
            reviewed.review.environment.replace(['/', '\\'], "-"),
        ));
        if under_way && !reviewed.replaces {
            reviewed.replaces = true;
            return;
        }
        match sums.and_then(|sums| Follow::begin(folder, reviewed, &mut record, &sums)) {
            Ok(mut follow) => {
                if let Some(watch) = &mut self.watch {
                    watch.expect(reviewed.saved.release());
                    follow.write(|recorder| recorder.add(&watch.last, true));
                }
                self.watched = Some(Watched::of(reviewed));
                reviewed.refused = None;
                reviewed.record = Some(record);
                self.stop_following("次の変更を見守り始めたので、ここで終わっています");
                self.follow = Some(follow);
                self.unfinished = None;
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

const REVIEW: &str = "確認.json";

/// The folder of a change: when it was approved, and for which environment.
const STAMP: &str = "%Y%m%d-%H%M%S";

fn approved_at(folder: &Path) -> Option<(Timestamp, &str)> {
    let name = folder.file_name()?.to_str()?;
    let (stamp, environment) = name.split_at_checked(15)?;
    let at = jiff::civil::DateTime::strptime(STAMP, stamp).ok()?;
    let at = at.to_zoned_datetime(jiff::tz::TimeZone::system()).ok()?;
    Some((at.timestamp(), environment.strip_prefix('-')?))
}

/// The last change of this environment, when its watch ended with Bicuspid.
pub fn unfinished(records: &Path, environment: &str) -> Option<PathBuf> {
    let environment = environment.replace(['/', '\\'], "-");
    records
        .read_dir()
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|folder| approved_at(folder).is_some_and(|(_, of)| of == environment))
        .max()
        .filter(|folder| recording::is_unfinished(folder))
}

/// A watch that ended with Bicuspid, up to the last look on the disk.
pub struct Resumed {
    follow: Follow,
    watch: Watch,
    saved: Saved,
}

impl Resumed {
    pub fn open(folder: PathBuf) -> Result<Self> {
        let (since, _) = approved_at(&folder).context("記録のフォルダではありません")?;
        let (mut recorder, recording) = Recorder::resume(&folder)?;
        let saved = match recording.review.clone() {
            Some(review) => Saved::Release(review),
            None => Saved::Plan(tf::Snapshot::parse(&std::fs::read_to_string(
                folder.join(REVIEW),
            )?)?),
        };
        let mut watch = recording.watch().context("記録が空です")?;
        let gap = Gap {
            since: watch.last.taken_at,
            reason: "Bicuspid が動いていませんでした".to_owned(),
        };
        recorder.lose(&gap)?;
        watch.lose(gap);
        Ok(Self {
            follow: Follow {
                since,
                folder,
                tape: Tape::Running(recorder),
            },
            watch,
            saved,
        })
    }
}

impl Follow {
    fn begin(
        folder: PathBuf,
        reviewed: &Reviewed,
        record: &mut Record,
        sums: &str,
    ) -> Result<Self> {
        settings::create_private_folder(&folder)?;
        let file = folder.join("確認した入力.sha256");
        settings::write_private(&file, sums)?;
        record.command = collect::guarded(&record.command, &file, &record.inputs);
        settings::write_private(
            &folder.join("確認の記録.md"),
            &bicuspid_core::report::markdown(&reviewed.review, Some(record)),
        )?;
        settings::write_private(&folder.join(REVIEW), &reviewed.saved.json()?)?;
        let recorder =
            Recorder::create(&folder.join(recording::FILE_NAME), reviewed.saved.release())?;
        Ok(Self {
            since: record.reviewed_at,
            folder,
            tape: Tape::Running(recorder),
        })
    }

    /// A full disk must not stop the view that the operator needs right now.
    fn write(&mut self, write: impl FnOnce(&mut Recorder) -> Result<()>) {
        if let Tape::Running(recorder) = &mut self.tape
            && let Err(error) = write(recorder)
        {
            self.tape = Tape::Broken(format!("{error:#}"));
        }
    }
}
