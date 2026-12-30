//! The window: which space and page are open, and the work behind them.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use bicuspid_core::{
    collect::{Reader, changed_input},
    config::{self, Config, Environment},
    exec::Tools,
    recording::Recorder,
    report,
    tf::progress::{Outcome, Progress},
};
use gpui_kit::component::{
    ActiveTheme as _, ElementExt as _, Icon, IconName, Sizable as _, StyledExt as _, Theme,
    TitleBar, WindowExt as _,
    alert::Alert,
    button::*,
    h_flex,
    input::InputState,
    notification::Notification,
    scroll::ScrollableElement as _,
    sidebar::{Sidebar, SidebarGroup, SidebarMenu, SidebarMenuItem},
    slider::{SliderEvent, SliderState},
    spinner::Spinner,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;

use crate::{
    draw::{clock, muted, show_path, stamp},
    live,
    pictures::{MARGIN, Sheet},
    settings::{self, Home, Settings},
    space::{self, Draft, Infra, Kind, Load, Resumed, Reviewed, Saved, Space},
    stage::{Look, Stage},
};

actions!(
    bicuspid,
    [
        OpenConfig,
        OpenFile,
        NewConfig,
        ShowRecords,
        ShowDocs,
        Refresh,
        ShowNow,
        ShowChange,
        ShowLive,
        ToggleMotion,
        Quit
    ]
);

macro_rules! key {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}
#[cfg(test)]
pub(crate) use key;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(key!("q"), Quit, None),
        KeyBinding::new(key!("o"), OpenConfig, None),
        KeyBinding::new(key!("shift-o"), OpenFile, None),
        KeyBinding::new(key!("r"), Refresh, None),
        KeyBinding::new(key!("1"), ShowNow, None),
        KeyBinding::new(key!("2"), ShowChange, None),
        KeyBinding::new(key!("3"), ShowLive, None),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Now,
    Change,
    Live,
}

impl Page {
    const ALL: [Self; 3] = [Self::Now, Self::Change, Self::Live];

    fn label(self) -> &'static str {
        match self {
            Self::Now => "現状",
            Self::Change => "変更",
            Self::Live => "ライブ",
        }
    }
}

/// What the program was started with.
#[derive(Debug, Default)]
pub struct Start {
    pub config: Option<PathBuf>,
    pub files: Vec<PathBuf>,
}

pub struct Workspace {
    home: Home,
    settings: Settings,
    /// Unknown until the login shell has answered.
    pub tools: Option<Arc<Tools>>,
    config: Option<PathBuf>,
    pub config_error: Option<String>,
    spaces: Vec<Space>,
    /// The titles of files that are still being read.
    opening: BTreeMap<u64, String>,
    next_id: u64,
    selected: Option<u64>,
    pub page: Page,
    pub reviewer: Entity<InputState>,
    pub open_rows: BTreeSet<usize>,
    pub passed_open: bool,
    pub stage: Entity<Stage>,
    /// The moment of a change that is on the stage, once somebody chose one.
    pub beat: Option<usize>,
    /// Since when that moment is shown, while they follow by themselves.
    pub tour: Option<Instant>,
    /// The resource somebody clicked on.
    pub site: Option<String>,
    /// Where a recording is.
    pub slider: Entity<SliderState>,
    /// How far each page of each space is scrolled.
    scrolls: BTreeMap<(u64, u8), ScrollHandle>,
    /// Shown as soon as there is a window to show them in.
    messages: Vec<String>,
    focus: FocusHandle,
}

/// A real switch from blue to green, to learn the screens without a cluster.
const EXERCISE: &str = include_str!("../../core/tests/recordings/switch.jsonl");
const TICK: Duration = Duration::from_millis(500);
const SIDEBAR: f32 = 230.;

impl Workspace {
    pub fn new(
        home: Home,
        start: Start,
        tools: Task<Tools>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = home.load();
        let reviewer = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("確認した人の名前");
            input.set_value(settings.reviewer.clone(), window, cx);
            input
        });
        cx.observe(&reviewer, |_, _, cx| cx.notify()).detach();
        // The one place where news covers neither the picture nor a button.
        let news = &mut Theme::global_mut(cx).notification;
        news.placement = Anchor::BottomLeft;
        news.width = px(SIDEBAR - 16.);
        news.margins.left = px(8.);
        news.margins.bottom = px(128.);
        cx.set_reduce_motion(settings.still);
        let system = cx.background_spawn(async { settings::system_is_still() });
        cx.spawn(async move |_, cx| {
            if system.await {
                cx.update(|cx| cx.set_reduce_motion(true));
            }
        })
        .detach();
        let stage = cx.new(|_| Stage::new());
        let slider = cx.new(|_| SliderState::new().min(0.).max(1.).step(1.));
        cx.subscribe(&slider, |this, _, event, cx| {
            if let SliderEvent::Change(value) = event
                && let Some(id) = this.selected
            {
                this.seek(id, value.end().round().max(0.) as usize, cx);
            }
        })
        .detach();
        let mut this = Self {
            stage,
            beat: None,
            tour: None,
            site: None,
            slider,
            scrolls: BTreeMap::new(),
            config: None,
            config_error: None,
            home,
            tools: None,
            spaces: Vec::new(),
            opening: BTreeMap::new(),
            next_id: 0,
            selected: None,
            page: Page::Now,
            reviewer,
            open_rows: BTreeSet::new(),
            passed_open: false,
            messages: Vec::new(),
            focus: cx.focus_handle(),
            settings,
        };
        this.focus.focus(window, cx);
        if let Some(config) = start.config.or_else(|| this.settings.config.clone()) {
            this.open_config(config, cx);
        }
        for file in start.files {
            this.open_file(&file, cx);
        }
        cx.spawn(async move |this, cx| {
            let tools = tools.await;
            this.update(cx, |this, cx| {
                this.tools = Some(Arc::new(tools));
                this.tick(cx);
            })
        })
        .detach_and_log_err(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                // The window is gone.
                if this.update(cx, Self::tick).is_err() {
                    break;
                }
            }
        })
        .detach();
        this
    }

    pub fn space(&mut self, id: u64) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|space| space.id == id)
    }

    pub fn current(&self) -> Option<&Space> {
        self.spaces
            .iter()
            .find(|space| Some(space.id) == self.selected)
    }

    fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.open_rows.clear();
        self.passed_open = false;
        self.show_beat(None);
        self.site = None;
        self.tick(cx);
        cx.notify();
    }

    pub fn turn_to(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.tick(cx);
        cx.notify();
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn open_config(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        // Someone may be watching a change in the old one.
        if let Some(space) = self.spaces.iter().find(|space| space.follow.is_some()) {
            self.messages.push(format!(
                "{} の見守りを終えてから、設定を開いてください",
                space.title
            ));
            return;
        }
        let config = Config::load(&path);
        self.config = Some(path.clone());
        self.spaces.retain(|space| space.playback().is_some());
        match config {
            Ok(config) => {
                self.config_error = None;
                self.settings.config = Some(path);
                self.remember();
                let at = self.spaces.len();
                for environment in config.environments {
                    let id = self.id();
                    let unfinished = space::unfinished(&self.home.records(), &environment.name);
                    let mut space = Space::cluster(id, environment);
                    if unfinished.is_some() {
                        self.messages.push(format!(
                            "{}: 前の変更の見守りが、途中で終わっています",
                            space.title
                        ));
                    }
                    space.unfinished = unfinished;
                    self.spaces.push(space);
                }
                // Environments come before files.
                self.spaces.rotate_left(at);
                self.selected = self.spaces.first().map(|space| space.id);
            }
            Err(error) => {
                self.config_error = Some(format!("{error:#}"));
                self.selected = self.spaces.first().map(|space| space.id);
            }
        }
        self.tick(cx);
        cx.notify();
    }

    fn remember(&mut self) {
        // Only convenience is lost when this fails.
        self.home.save(&self.settings).ok();
    }

    pub fn open_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        let title = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let path = path.to_owned();
        self.add_file(title, cx, move || {
            std::fs::read_to_string(&path)
                .with_context(|| format!("{} を開けません", path.display()))
        });
    }

    /// A long recording takes some seconds to read, so not on this thread.
    fn add_file(
        &mut self,
        title: String,
        cx: &mut Context<Self>,
        read: impl FnOnce() -> Result<String> + Send + 'static,
    ) {
        let id = self.id();
        self.opening.insert(id, title.clone());
        let space = cx.background_spawn(async move { Space::file(id, title, &read()?) });
        cx.spawn(async move |this, cx| {
            let space = space.await;
            this.update(cx, |this, cx| this.show_file(id, space, cx))
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn show_file(&mut self, id: u64, space: Result<Space>, cx: &mut Context<Self>) {
        self.opening.remove(&id);
        match space {
            Ok(space) => {
                self.page = match space.playback() {
                    Some(playback) if playback.length() > 1 => Page::Live,
                    _ => Page::Change,
                };
                self.spaces.push(space);
                self.select(id, cx);
            }
            Err(error) => self.messages.push(format!("{error:#}")),
        }
        cx.notify();
    }

    pub fn open_exercise(&mut self, cx: &mut Context<Self>) {
        self.add_file("練習：切り替えの記録".to_owned(), cx, || {
            Ok(EXERCISE.to_owned())
        });
    }

    fn close_file(&mut self, id: u64, cx: &mut Context<Self>) {
        self.spaces.retain(|space| space.id != id);
        if self.selected == Some(id) {
            self.selected = self.spaces.first().map(|space| space.id);
        }
        cx.notify();
    }

    /// Runs `work` for an environment away from the window, then hands the
    /// answer to `done`.
    fn ask<T: Send + 'static>(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Tools, &Environment) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> bool {
        let Some(tools) = self.tools.clone() else {
            return false;
        };
        let Some(environment) = self
            .space(id)
            .and_then(|space| space.environment().cloned())
        else {
            return false;
        };
        let answer = cx.background_spawn(async move { work(&tools, &environment) });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| {
                done(this, answer, cx);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        true
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let (selected, page) = (self.selected, self.page);
        for space in &mut self.spaces {
            space.advance();
        }
        self.advance_tour();
        let due: Vec<u64> = self
            .spaces
            .iter()
            .filter(|space| space.environment().is_some())
            .filter(|space| Some(space.id) == selected || space.follow.is_some())
            .filter(|space| space.is_due(page == Page::Live))
            .map(|space| space.id)
            .collect();
        for id in due {
            self.read(id, cx);
        }
        if page == Page::Now
            && let Some(space) = self.current()
            && matches!(space.infra, Load::Idle)
            && space
                .environment()
                .is_some_and(|environment| environment.terraform.is_some())
        {
            let id = space.id;
            self.read_infra(id, cx);
        }
        // The age of what is on screen moves on even when nothing else does.
        cx.notify();
    }

    fn read(&mut self, id: u64, cx: &mut Context<Self>) {
        // The operator may still run a command that no longer fits its files.
        let inputs = self
            .space(id)
            .and_then(|space| Some(space.reviewed.ready()?.review.inputs.clone()))
            .unwrap_or_default();
        let asked = self.ask(
            id,
            cx,
            move |tools, environment| {
                let log = environment
                    .terraform
                    .as_ref()
                    .and_then(|terraform| terraform.log.as_ref());
                let progress = log
                    .and_then(|log| std::fs::read_to_string(log).ok())
                    .map(|text| Progress::parse(&text));
                (
                    Reader { tools, environment }.live(),
                    progress.unwrap_or_default(),
                    changed_input(&inputs),
                )
            },
            move |this, (answer, progress, changed), _| {
                let Some(space) = this.space(id) else { return };
                let failed = progress.outcome == Outcome::Failed
                    && space.progress.outcome == Outcome::Running;
                let news = space.take(answer, changed);
                space.progress = progress;
                let title = space.title.clone();
                let failed = failed.then_some("Terraform の適用が途中で失敗しました");
                // The operator may be on another page.
                for news in news.into_iter().chain(failed) {
                    this.messages.push(format!("{title}: {news}"));
                }
            },
        );
        if asked && let Some(space) = self.space(id) {
            space.reading = Some(Instant::now());
        }
    }

    pub fn read_infra(&mut self, id: u64, cx: &mut Context<Self>) {
        let asked = self.ask(
            id,
            cx,
            |tools, environment| {
                environment
                    .terraform()
                    .and_then(|terraform| terraform.state(tools))
            },
            move |this, answer, _| {
                if let Some(space) = this.space(id) {
                    space.infra = answer.map(Infra::new).into();
                }
            },
        );
        if asked && let Some(space) = self.space(id) {
            space.infra = Load::Busy;
        }
    }

    pub fn diagnose(&mut self, id: u64, cx: &mut Context<Self>) {
        let asked = self.ask(
            id,
            cx,
            |tools, environment| {
                let mut checks = Vec::new();
                Reader { tools, environment }.diagnose(|check| checks.push(check));
                checks
            },
            move |this, checks, _| {
                if let Some(space) = this.space(id) {
                    space.checks = Load::Ready(checks);
                }
            },
        );
        if asked && let Some(space) = self.space(id) {
            space.checks = Load::Busy;
        }
    }

    pub fn review(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(space) = self.space(id) else { return };
        let draft = space.draft.clone();
        let change = match space.change() {
            Ok(change) => change,
            Err(error) => {
                space.reviewed = Load::Failed(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        let kind = draft.kind;
        let asked = self.ask(
            id,
            cx,
            move |tools, environment| {
                let reader = Reader { tools, environment };
                match kind {
                    Kind::Upgrade | Kind::Release => reader.review(&change).map(Saved::Release),
                    Kind::Plan => reader.review_plan(draft.plan.as_deref()).map(Saved::Plan),
                }
            },
            move |this, answer, _| {
                this.open_rows.clear();
                this.show_beat(None);
                if let Some(space) = this.space(id) {
                    space.reviewed = answer.map(Reviewed::new).into();
                }
            },
        );
        if asked && let Some(space) = self.space(id) {
            space.reviewed = Load::Busy;
        }
        cx.notify();
    }

    /// A changed draft needs a new review.
    pub fn edit(&mut self, id: u64, cx: &mut Context<Self>, edit: impl FnOnce(&mut Draft)) {
        if let Some(space) = self.space(id)
            && !space.reviewed.is_busy()
        {
            edit(&mut space.draft);
            space.reviewed = Load::Idle;
        }
        cx.notify();
    }

    pub fn reset_draft(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(values) = self
            .space(id)
            .and_then(|space| Some(space.environment()?.values.clone()))
        else {
            return;
        };
        self.edit(id, cx, |draft| draft.values = values);
    }

    fn pick(
        &mut self,
        multiple: bool,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Context<Self>) + 'static,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update(cx, |this, cx| done(this, paths, cx))?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    pub fn pick_values(&mut self, id: u64, cx: &mut Context<Self>) {
        // One at a time: the order decides which file wins.
        self.pick(false, cx, move |this, paths, cx| {
            this.edit(id, cx, |draft| draft.values.extend(paths))
        });
    }

    pub fn pick_plan(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pick(false, cx, move |this, paths, cx| {
            this.edit(id, cx, |draft| draft.plan = paths.into_iter().next())
        });
    }

    pub fn accept(&mut self, id: u64, finding: usize, cx: &mut Context<Self>) {
        if let Some(Load::Ready(reviewed)) = self.space(id).map(|space| &mut space.reviewed)
            && let Some(finding) = reviewed.review.findings.get(finding)
        {
            reviewed.acknowledged.toggle(finding);
        }
        cx.notify();
    }

    pub fn approve(&mut self, id: u64, cx: &mut Context<Self>) {
        let reviewer = self.reviewer.read(cx).value().to_string();
        let records = self.home.records();
        if let Some(space) = self.space(id) {
            space.approve(&reviewer, &records);
        }
        self.settings.reviewer = reviewer;
        self.remember();
        cx.notify();
    }

    pub fn stop_following(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(space) = self.space(id) {
            space.stop_following("「見守りを終える」が押されました");
        }
        cx.notify();
    }

    /// A long recording takes some seconds to read, so not on this thread.
    pub fn resume(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(space) = self.space(id) else { return };
        let Some(folder) = space.unfinished.take() else {
            return;
        };
        self.page = Page::Live;
        self.opening.insert(id, "途中の見守り".to_owned());
        let resumed = cx.background_spawn(async move { Resumed::open(folder) });
        cx.spawn(async move |this, cx| {
            let resumed = resumed.await;
            this.update(cx, |this, cx| {
                this.opening.remove(&id);
                match (resumed, this.space(id)) {
                    (Ok(resumed), Some(space)) => space.resume(resumed),
                    (Err(error), _) => this.messages.push(format!("{error:#}")),
                    (Ok(_), None) => {}
                }
                this.tick(cx);
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    pub fn close_unfinished(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(folder) = self.space(id).and_then(|space| space.unfinished.take())
            && let Err(error) =
                Recorder::close(&folder, "Bicuspid を終了した後は、見守っていません")
        {
            self.messages.push(format!("{error:#}"));
        }
        cx.notify();
    }

    pub fn play(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(space) = self.space(id) {
            space.toggle_playing();
        }
        cx.notify();
    }

    pub fn step(&mut self, id: u64, by: isize, cx: &mut Context<Self>) {
        if let Some(at) = self.space(id).and_then(|space| Some(space.playback()?.at)) {
            self.seek(id, at.saturating_add_signed(by), cx);
        }
    }

    pub fn seek(&mut self, id: u64, at: usize, cx: &mut Context<Self>) {
        if let Some(space) = self.space(id) {
            space.pause();
            space.seek(at);
        }
        cx.notify();
    }

    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.settings.look = look;
        self.stage.update(cx, |stage, _| stage.leave());
        self.remember();
        cx.notify();
    }

    fn toggle_motion(&mut self, cx: &mut Context<Self>) {
        self.settings.still = !cx.reduce_motion();
        self.remember();
        cx.set_reduce_motion(self.settings.still);
        self.messages.push(
            if self.settings.still {
                "図の動きを止めました。変わったときは、すぐに次の形になります"
            } else {
                "図が動くようにしました"
            }
            .to_owned(),
        );
        cx.notify();
    }

    pub fn look(&self) -> Look {
        self.settings.look
    }

    fn save_as(
        &mut self,
        name: String,
        text: impl FnOnce(&Path) -> Result<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        let folder = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = path.await {
                let saved = text(&path).and_then(|text| settings::write_private(&path, &text));
                this.update(cx, |this, cx| {
                    this.messages.push(match saved {
                        Ok(()) => format!("{} に保存しました", path.display()),
                        Err(error) => format!("{error:#}"),
                    });
                    cx.notify();
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn file_name(space: &Space, extension: &str) -> String {
        let now = Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::system());
        format!(
            "{}-{}.{extension}",
            space.title.replace(['/', ':'], "-"),
            now.strftime("%Y%m%d-%H%M")
        )
    }

    pub fn save_report(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(space) = self.space(id) else { return };
        let name = Self::file_name(space, "md");
        let Some(reviewed) = space.reviewed.ready() else {
            return;
        };
        let (review, record) = (reviewed.review.clone(), reviewed.record.clone());
        self.save_as(
            name,
            move |path| {
                let html = path
                    .extension()
                    .is_some_and(|extension| extension == "html");
                Ok(if html {
                    report::html(&review, record.as_ref())
                } else {
                    report::markdown(&review, record.as_ref())
                })
            },
            cx,
        );
    }

    pub fn save_review(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(space) = self.space(id) else { return };
        let name = Self::file_name(space, "json");
        let Some(json) = space.reviewed.ready().map(|reviewed| reviewed.saved.json()) else {
            return;
        };
        self.save_as(name, move |_| json, cx);
    }

    fn new_config(&mut self, cx: &mut Context<Self>) {
        let folder = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(config::FILE_NAME));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = path.await {
                let made = std::fs::File::create_new(&path).and_then(|mut file| {
                    std::io::Write::write_all(&mut file, config::TEMPLATE.as_bytes())
                });
                this.update(cx, |this, cx| {
                    match made {
                        Ok(()) => {
                            cx.open_with_system(&path);
                            this.open_config(path, cx);
                        }
                        Err(error) => this
                            .messages
                            .push(format!("{} を作れません: {error}", path.display())),
                    }
                    cx.notify();
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (environments, files): (Vec<&Space>, Vec<&Space>) = self
            .spaces
            .iter()
            .partition(|space| space.environment().is_some());
        let danger = cx.theme().danger;
        let mut item = |space: &Space| {
            let id = space.id;
            let icon = match (
                &space.lost,
                space.follow.is_some(),
                space.environment().is_some(),
            ) {
                (Some(_), ..) => IconName::CircleAlert,
                (None, true, _) => IconName::Eye,
                (None, false, true) => IconName::Globe,
                (None, false, false) => IconName::File,
            };
            let production = space.production;
            SidebarMenuItem::new(space.title.clone())
                .id(("space", id))
                .icon(icon)
                .active(self.selected == Some(id))
                .when(production, |item| {
                    item.suffix(move |_, _| {
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(danger)
                            .child("本番")
                    })
                })
                .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
        };
        let mut groups = Vec::new();
        if !environments.is_empty() {
            groups.push(
                SidebarGroup::new("環境")
                    .child(SidebarMenu::new().children(environments.into_iter().map(&mut item))),
            );
        }
        if !files.is_empty() {
            groups.push(
                SidebarGroup::new("記録と確認ファイル")
                    .child(SidebarMenu::new().children(files.into_iter().map(&mut item))),
            );
        }
        Sidebar::new("spaces")
            .w(px(SIDEBAR))
            .children(groups)
            .footer(
                v_flex()
                    .w_full()
                    .items_start()
                    .gap_1()
                    .child(
                        Button::new("open-file")
                            .small()
                            .ghost()
                            .icon(IconName::FolderOpen)
                            .label("記録・確認ファイルを開く")
                            .on_click(cx.listener(|this, _, _, cx| this.choose_file(cx))),
                    )
                    .child(
                        Button::new("open-config")
                            .small()
                            .ghost()
                            .icon(IconName::Settings)
                            .label("設定を開く")
                            .on_click(cx.listener(|this, _, _, cx| this.choose_config(cx))),
                    )
                    .child(
                        Button::new("exercise")
                            .small()
                            .ghost()
                            .icon(IconName::BookOpen)
                            .label("記録で練習する")
                            .on_click(cx.listener(|this, _, _, cx| this.open_exercise(cx))),
                    ),
            )
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        self.pick(true, cx, |this, paths, cx| {
            paths.iter().for_each(|path| this.open_file(path, cx))
        });
    }

    fn choose_config(&mut self, cx: &mut Context<Self>) {
        self.pick(false, cx, |this, paths, cx| {
            if let Some(path) = paths.into_iter().next() {
                this.open_config(path, cx);
            }
        });
    }

    fn header(&self, space: &Space, cx: &mut Context<Self>) -> Div {
        let id = space.id;
        let danger = cx.theme().danger;
        let revision = space.live().map(|live| match live.release.revision {
            0 => "未インストール".to_owned(),
            revision => format!("revision {revision}（{}）", live.release.status),
        });
        let age = space
            .live()
            .map(|live| match (space.playback(), &space.lost) {
                (Some(_), _) => format!("記録 {}", stamp(live.taken_at, Timestamp::now())),
                (None, Some(_)) => format!("途切れています。最後は {}", clock(live.taken_at)),
                (None, None) => {
                    let seconds = Timestamp::now()
                        .duration_since(live.taken_at)
                        .as_secs()
                        .max(0);
                    format!("{}（{seconds} 秒前）", clock(live.taken_at))
                }
            });
        h_flex()
            .w_full()
            .flex_shrink_0()
            .h(px(46.))
            .px_4()
            .gap_4()
            .when(space.production, |header| {
                header.border_t_2().border_color(danger)
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(relative(0.75))
                            .truncate()
                            .text_lg()
                            .font_semibold()
                            .child(space.title.clone()),
                    )
                    .when(space.production, |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(rgb(0xc62828))
                                .text_color(white())
                                .text_xs()
                                .font_semibold()
                                .child("本番"),
                        )
                    })
                    .child(
                        muted(
                            [revision.unwrap_or_default(), space.detail.clone()].join(" "),
                            cx,
                        )
                        .min_w_0()
                        .text_xs()
                        .truncate(),
                    ),
            )
            .child(
                div().flex_shrink_0().child(
                    TabBar::new("pages")
                        .segmented()
                        .children(Page::ALL.map(|page| Tab::new().label(page.label())))
                        .selected_index(
                            Page::ALL
                                .iter()
                                .position(|page| *page == self.page)
                                .unwrap_or(0),
                        )
                        .on_click(cx.listener(|this, index: &usize, _, cx| {
                            this.turn_to(Page::ALL[*index], cx)
                        })),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .justify_end()
                    .gap_2()
                    .children(age.map(|age| muted(age, cx).min_w_0().text_xs().truncate()))
                    .child(div().flex_shrink_0().child(self.look_switch(cx)))
                    .when(space.environment().is_some(), |row| {
                        row.child(
                            Button::new("refresh")
                                .small()
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .tooltip("いま読み直す")
                                .accessibility_label("いま読み直す")
                                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                        )
                    })
                    .when(space.playback().is_some(), |row| {
                        row.child(
                            Button::new("close-file")
                                .small()
                                .ghost()
                                .icon(IconName::Close)
                                .tooltip("閉じる")
                                .accessibility_label("このファイルを閉じる")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.close_file(id, cx)),
                                ),
                        )
                    }),
            )
    }

    /// Down to what the page tells below the picture.
    pub fn scroll_below(&self, cx: &mut Context<Self>) {
        let scroll = self.selected.map(|id| (id, self.page as u8));
        if let Some(scroll) = scroll.and_then(|page| self.scrolls.get(&page)) {
            scroll.scroll_to_top_of_item(1);
            cx.notify();
        }
    }

    /// A page: what stays in sight above and below, and the middle that scrolls.
    fn sheet(&self, sheet: Sheet, scroll: &ScrollHandle, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (line, fill) = (theme.border, theme.muted.opacity(0.4));
        let stage = self.stage.downgrade();
        let (more, below) = sheet.more.unzip();
        let body = match sheet.body {
            Some(body) => div().w_full().p_4().child(body),
            None => self.picture(more, cx),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(!sheet.top.is_empty(), |page| {
                page.child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .px_4()
                        .pb_2()
                        .gap_2()
                        .children(sheet.top),
                )
            })
            .child(
                div()
                    .flex_1()
                    // Whatever is above and below: the middle is never gone.
                    .min_h(px(160.))
                    .w_full()
                    .border_t_1()
                    .border_color(line)
                    .on_prepaint(move |bounds, window, cx| {
                        let room = f32::from(bounds.size.height) - MARGIN;
                        let moved = stage.update(cx, |stage, _| stage.set_room(room));
                        if moved.unwrap_or(false) {
                            let stage = stage.clone();
                            window.on_next_frame(move |_, cx| {
                                stage.update(cx, |_, cx| cx.notify()).ok();
                            });
                        }
                    })
                    .child(
                        div()
                            .id("page")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(scroll)
                            .child(body)
                            .children(below.map(|below| div().w_full().p_4().child(below)))
                            .vertical_scrollbar(scroll),
                    ),
            )
            .children(sheet.foot.map(|foot| {
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(line)
                    .bg(fill)
                    .child(foot)
            }))
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(space) = self.selected.and_then(|id| self.space(id)) {
            space.read_at = None;
        }
        self.tick(cx);
    }

    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let step = |title: &'static str, text: &'static str| {
            v_flex()
                .gap_1()
                .child(div().font_medium().child(title))
                .child(muted(text, cx))
        };
        let steps = v_flex()
            .gap_4()
            .child(step("現状", "何がどこで動き、新しい接続がどこへ行くかを、図で見ます。"))
            .child(step("変更", "Helm や Terraform で何が変わるかを、適用する前に同じ図で見ます。止めるべき理由があれば教えます。"))
            .child(step("ライブ", "適用している間、Pod が入れ替わっていく様子を同じ図で見守ります。"));
        v_flex().size_full().items_center().justify_center().child(
            v_flex()
                .w(px(640.))
                .gap_6()
                .child(div().text_2xl().font_semibold().child("デプロイを、分かったうえで進める"))
                .children(self.config_error.clone().map(|error| {
                    Alert::error("config-error", error).title("設定を読めません")
                }))
                .child(steps)
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            Button::new("welcome-open")
                                .primary()
                                .label("チームの設定を開く")
                                .on_click(cx.listener(|this, _, _, cx| this.choose_config(cx))),
                        )
                        .child(
                            Button::new("welcome-new")
                                .label("設定を新しく作る")
                                .on_click(cx.listener(|this, _, _, cx| this.new_config(cx))),
                        )
                        .child(
                            Button::new("welcome-exercise")
                                .label("記録で練習する")
                                .on_click(cx.listener(|this, _, _, cx| this.open_exercise(cx))),
                        ),
                )
                .child(muted("Bicuspid はクラスタにも Google Cloud にも書き込みません。適用は、いつもの端末で行います。", cx)),
        )
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for message in std::mem::take(&mut self.messages) {
            // Not while this view is being drawn.
            window.defer(cx, move |window, cx| {
                window.push_notification(Notification::new().message(message), cx)
            });
        }
        // The button that had it can be gone with its page, and the shortcuts
        // and menus with it.
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        self.set_stage(window, cx);
        let place = self.config.as_deref().map(show_path).unwrap_or_default();
        let scroll = self.selected.map(|id| (id, self.page as u8));
        let scroll = scroll.map(|page| self.scrolls.entry(page).or_default().clone());
        let page: AnyElement = match self.current() {
            None => self.welcome(cx).into_any_element(),
            Some(space) => {
                let sheet = match self.page {
                    Page::Now => self.now_page(space, cx),
                    Page::Change => self.change_page(space, cx),
                    Page::Live => self.live_page(space, cx),
                };
                v_flex()
                    .size_full()
                    .min_w_0()
                    .child(self.header(space, cx))
                    .children(self.config_error.clone().map(|error| {
                        div()
                            .px_5()
                            .pt_3()
                            .child(Alert::error("config-error", error).title("設定を読めません"))
                    }))
                    // On every page, because nobody may look at a change that
                    // is still going on.
                    .children(
                        space
                            .unfinished
                            .as_ref()
                            .map(|_| div().px_5().pt_3().child(live::unfinished(space.id, cx))),
                    )
                    .child(self.sheet(sheet, &scroll.unwrap_or_default(), cx))
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &OpenConfig, _, cx| this.choose_config(cx)))
            .on_action(cx.listener(|this, _: &NewConfig, _, cx| this.new_config(cx)))
            .on_action(cx.listener(|this, _: &OpenFile, _, cx| this.choose_file(cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &ShowNow, _, cx| this.turn_to(Page::Now, cx)))
            .on_action(cx.listener(|this, _: &ShowChange, _, cx| this.turn_to(Page::Change, cx)))
            .on_action(cx.listener(|this, _: &ShowLive, _, cx| this.turn_to(Page::Live, cx)))
            .on_action(cx.listener(|this, _: &ToggleMotion, _, cx| this.toggle_motion(cx)))
            .on_action(cx.listener(|this, _: &ShowRecords, _, cx| {
                let records = this.home.records();
                if settings::create_private_folder(&records).is_ok() {
                    cx.reveal_path(&records);
                }
            }))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_3()
                        .text_sm()
                        .child(Icon::new(IconName::Network).small())
                        .min_w_0()
                        .child(div().font_semibold().child("Bicuspid"))
                        // The name of the file is at its end.
                        .child(
                            muted(place, cx)
                                .min_w_0()
                                .text_xs()
                                .truncate()
                                .text_ellipsis_start(),
                        )
                        .children(self.opening.values().map(|title| {
                            h_flex()
                                .flex_shrink_0()
                                .gap_1()
                                .text_xs()
                                .child(Spinner::new().xsmall())
                                .child(format!("{title} を開いています"))
                        })),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_stretch()
                    .when(!self.spaces.is_empty(), |row| row.child(self.sidebar(cx)))
                    .child(div().flex_1().min_w_0().h_full().child(page)),
            )
    }
}
