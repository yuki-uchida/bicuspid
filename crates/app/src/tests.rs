//! The window as an operator uses it, against programs that answer what a real
//! cluster answered after step 1 of an update.

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use std::{
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

// Not the one of gpui_kit, whose expansion ends in this one.
use core::prelude::v1::test;

use cutover_core::exec::Tools;
use gpui_kit::base::Root;
use gpui_kit::test::{TestAppContextExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::*;
use jiff::Timestamp;
use serde_json::{Value, json};

use crate::{
    app::{self, Page, Start, Workspace},
    settings::Home,
    space::{Space, Tape},
};

/// The content of every Secret in the recorded answers, plain and in base64.
const SECRETS: [&str; 2] = ["PLANTED-SECRET", "UExBTlRFRC1TRUNSRVQ"];
const SOON: Duration = Duration::from_secs(20);

/// A machine with a team's configuration and a cluster of its own.
struct Desk {
    folder: tempfile::TempDir,
}

impl Desk {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path();
        let recorded = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../core/tests/cluster"
        ));
        for part in ["bin", "chart"] {
            std::fs::create_dir(at.join(part)).unwrap();
        }
        for file in recorded
            .read_dir()
            .unwrap()
            .chain(recorded.join("bin").read_dir().unwrap())
        {
            let file = file.unwrap().path();
            if file.is_file() {
                std::fs::copy(&file, at.join(file.strip_prefix(recorded).unwrap())).unwrap();
            }
        }
        std::fs::write(at.join("chart/Chart.yaml"), "name: moq-wasm\n").unwrap();
        std::fs::write(at.join("next.yaml"), "# after\n").unwrap();
        std::fs::write(
            at.join("cutover.toml"),
            "schema = 1\n[[environment]]\nname = \"production\"\nlabel = \"東京本番\"\n\
             production = true\ncontext = \"gke\"\nnamespace = \"moqt\"\nrelease = \"moqt\"\n\
             chart = \"chart\"\nvalues = [\"next.yaml\"]\nsessions = \"redis-exec\"\n",
        )
        .unwrap();
        Self { folder }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Value)) {
        let mut value = serde_json::from_slice(&std::fs::read(self.path(name)).unwrap()).unwrap();
        change(&mut value);
        std::fs::write(self.path(name), value.to_string()).unwrap();
    }

    /// The cluster once the reviewed change is through.
    fn apply(&self) {
        std::fs::copy(self.path("after.yaml"), self.path("before.yaml")).unwrap();
        self.change("status.json", |status| status["version"] = json!(10));
        let old = |name: &Value| {
            let name = name.as_str().unwrap();
            name == "moqt-relay-0" || name == "moqt-relay-1"
        };
        self.change("pods.json", |pods| {
            let pods = pods["items"].as_array_mut().unwrap();
            pods.retain(|pod| !old(&pod["metadata"]["name"]));
        });
        self.change("registry.json", |relays| {
            let relays = relays.as_array_mut().unwrap();
            relays.retain(|relay| !old(&relay["relay_id"]));
            relays[0]["client_sessions"] = json!("22");
        });
        self.change("workloads.json", |objects| {
            for object in objects["items"].as_array_mut().unwrap() {
                if object["metadata"]["name"] != "moqt-relay" {
                    continue;
                }
                match object["kind"].as_str().unwrap() {
                    "StatefulSet" => object["spec"]["replicas"] = json!(0),
                    _ => object["spec"]["selector"]["moq-wasm.io/relay-group"] = json!("next"),
                }
            }
        });
    }

    fn open(&self, cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<Workspace>) {
        let config = Some(self.path("cutover.toml"));
        self.start(config, size(px(1360.), px(3000.)), cx)
    }

    fn start(
        &self,
        config: Option<PathBuf>,
        size: Size<Pixels>,
        cx: &mut TestAppContext,
    ) -> (WindowHandle<Root>, Entity<Workspace>) {
        cx.update(gpui_kit::init);
        cx.update(app::bind_keys);
        let tools = Tools::from_path(format!(
            "{}:/usr/bin:/bin",
            self.path("bin").to_str().unwrap()
        ));
        let start = Start {
            config,
            files: Vec::new(),
        };
        let mut workspace = None;
        let window = cx.open_window(size, |window, cx| {
            let home = Home::at(&self.path("home"));
            let view = cx.new(|cx| Workspace::new(home, start, Task::ready(tools), window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        (window, workspace.unwrap())
    }

    fn records(&self) -> Vec<PathBuf> {
        let Ok(records) = self.path("home/records").read_dir() else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = records
            .flat_map(|record| record.unwrap().path().read_dir().unwrap())
            .map(|file| file.unwrap().path())
            .collect();
        files.sort();
        files
    }
}

fn click(window: WindowHandle<Root>, id: impl Into<ElementId>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
}

async fn appears(window: WindowHandle<Root>, id: impl Into<ElementId>, cx: &mut TestAppContext) {
    let id = id.into();
    cx.wait_for(window.into(), SOON, move |window, _| {
        window.try_find(id.clone()).is_some()
    })
    .await;
}

/// Ticks off every point that needs it, and tells how many there were.
fn accept_all(window: WindowHandle<Root>, cx: &mut TestAppContext) -> usize {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        (0..20usize)
            .filter(|index| {
                let there = window.try_find(("accept", *index)).is_some();
                if there {
                    window.click(("accept", *index), cx);
                }
                there
            })
            .count()
    })
    .unwrap()
}

fn type_name(window: WindowHandle<Root>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("reviewer", cx);
        window.input("Aoi", cx);
    })
    .unwrap();
}

/// Reviews the change of the configuration and accepts every point of it.
async fn review(
    window: WindowHandle<Root>,
    workspace: &Entity<Workspace>,
    cx: &mut TestAppContext,
) {
    workspace.update(cx, |workspace, cx| workspace.turn_to(Page::Change, cx));
    click(window, "review", cx);
    appears(window, "approve", cx).await;
    assert!(accept_all(window, cx) > 0);
    type_name(window, cx);
}

fn with_space<T>(
    workspace: &Entity<Workspace>,
    cx: &mut TestAppContext,
    read: impl FnOnce(&Space) -> T,
) -> T {
    workspace.read_with(cx, |workspace, _| read(workspace.current().unwrap()))
}

/// Why no command was handed out.
fn refusal(workspace: &Entity<Workspace>, cx: &mut TestAppContext) -> String {
    with_space(workspace, cx, |space| {
        let reviewed = space.reviewed.ready().unwrap();
        assert!(reviewed.record.is_none());
        reviewed.refused.clone().unwrap_or_default()
    })
}

#[gpui_kit::test]
async fn a_cutover_from_review_to_its_end(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.open(cx);
    review(window, &workspace, cx).await;
    click(window, "approve", cx);
    appears(window, "go-live", cx).await;

    let records = desk.records();
    assert_eq!(records.len(), 3);
    for record in &records {
        let mode = record.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{}", record.display());
        let text = std::fs::read_to_string(record).unwrap();
        for secret in SECRETS {
            assert!(!text.contains(secret), "{}", record.display());
        }
    }

    click(window, "go-live", cx);
    desk.apply();
    click(window, "refresh", cx);
    cx.run_until_parked();
    with_space(&workspace, cx, |space| {
        assert_eq!(space.live().unwrap().release.revision, 10);
        let watch = space.watch.as_ref().unwrap();
        assert!(watch.finished_at.is_some(), "{:?}", watch.steps());
        assert!(matches!(
            space.follow.as_ref().unwrap().tape,
            Tape::Running(_)
        ));
    });

    // The recording goes on until the operator ends it.
    desk.change("status.json", |status| status["version"] = json!(11));
    click(window, "refresh", cx);
    cx.run_until_parked();
    click(window, "stop-follow", cx);
    with_space(&workspace, cx, |space| assert!(space.follow.is_none()));

    // The recording plays without the cluster.
    let recording = records
        .iter()
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .unwrap();
    workspace.update(cx, |workspace, cx| workspace.open_file(recording, cx));
    cx.run_until_parked();
    with_space(&workspace, cx, |space| {
        let states = &space.playback().unwrap().states;
        assert_eq!(states.last().unwrap().release.revision, 11);
    });
}

#[gpui_kit::test]
async fn the_command_needs_every_point_and_a_name(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.open(cx);
    let id = with_space(&workspace, cx, |space| space.id);
    let approve = |cx: &mut TestAppContext| {
        click(window, "approve", cx);
        // Even if the button were not disabled.
        workspace.update(cx, |workspace, cx| workspace.approve(id, cx));
        refusal(&workspace, cx)
    };
    workspace.update(cx, |workspace, cx| workspace.turn_to(Page::Change, cx));
    click(window, "review", cx);
    appears(window, "approve", cx).await;
    type_name(window, cx);
    assert!(approve(cx).contains("確認していない項目"));
    assert!(accept_all(window, cx) > 0);
    cx.update_window(window.into(), |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace
                .reviewer
                .update(cx, |input, cx| input.set_value("  ", window, cx))
        });
    })
    .unwrap();
    assert!(approve(cx).contains("名前"));
    assert!(desk.records().is_empty());
}

#[gpui_kit::test]
async fn a_review_that_is_out_of_date_hands_out_nothing(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.open(cx);
    let id = with_space(&workspace, cx, |space| space.id);

    // Someone edits the values between the review and the approval.
    review(window, &workspace, cx).await;
    std::fs::write(desk.path("next.yaml"), "# after\nmore: true\n").unwrap();
    click(window, "approve", cx);
    assert!(refusal(&workspace, cx).contains("next.yaml が変わりました"));

    // Someone else applies something.
    click(window, "review", cx);
    cx.run_until_parked();
    assert!(accept_all(window, cx) > 0);
    desk.change("status.json", |status| status["version"] = json!(10));
    click(window, "refresh", cx);
    cx.run_until_parked();
    workspace.update(cx, |workspace, cx| workspace.approve(id, cx));
    assert!(refusal(&workspace, cx).contains("revision が 9 から 10"));
    assert!(desk.records().is_empty());
}

#[gpui_kit::test]
async fn a_lost_cluster_is_never_shown_as_current(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.open(cx);
    cx.run_until_parked();
    let seen = with_space(&workspace, cx, |space| {
        assert!(space.lost.is_none());
        space.live().unwrap().taken_at
    });
    std::fs::remove_file(desk.path("bin/kubectl")).unwrap();
    click(window, "refresh", cx);
    cx.run_until_parked();
    with_space(&workspace, cx, |space| {
        assert_eq!(space.live().unwrap().taken_at, seen);
        assert!(space.lost.as_ref().unwrap().contains("kubectl"));
    });
    click(window, "diagnose", cx);
    cx.run_until_parked();
    with_space(&workspace, cx, |space| {
        let checks = space.checks.ready().unwrap();
        assert!(checks[0].result.is_err());
    });
}

/// The log of the last apply stays where it is until the next one starts.
#[gpui_kit::test]
async fn an_earlier_apply_is_not_taken_for_this_one(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let config = std::fs::read_to_string(desk.path("cutover.toml")).unwrap();
    std::fs::write(
        desk.path("cutover.toml"),
        config + "[environment.terraform]\ndir = \"infra\"\nlog = \"apply.jsonl\"\n",
    )
    .unwrap();
    let log = include_str!("../../core/tests/terraform/apply-failed.jsonl");
    std::fs::write(desk.path("apply.jsonl"), log).unwrap();
    let (window, workspace) = desk.open(cx);
    with_space(&workspace, cx, |space| assert!(space.progress().is_some()));

    review(window, &workspace, cx).await;
    click(window, "approve", cx);
    with_space(&workspace, cx, |space| {
        assert!(space.follow.is_some());
        assert!(space.progress().is_none());
    });
    let year = Timestamp::now().strftime("%Y-").to_string();
    let next = (year[..4].parse::<i32>().unwrap() + 1).to_string();
    std::fs::write(
        desk.path("apply.jsonl"),
        log.replace(
            "\"@timestamp\":\"2026-",
            &format!("\"@timestamp\":\"{next}-"),
        ),
    )
    .unwrap();
    click(window, "refresh", cx);
    cx.run_until_parked();
    with_space(&workspace, cx, |space| assert!(space.progress().is_some()));
}

/// What was clicked last is gone with its page.
#[gpui_kit::test]
async fn shortcuts_survive_what_had_the_focus(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let config = std::fs::read_to_string(desk.path("cutover.toml")).unwrap();
    std::fs::write(
        desk.path("cutover.toml"),
        config + "[environment.terraform]\ndir = \"infra\"\n",
    )
    .unwrap();
    let (window, workspace) = desk.open(cx);
    workspace.update(cx, |workspace, cx| workspace.turn_to(Page::Change, cx));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within("kind").click(2usize, cx);
    })
    .unwrap();
    for (key, page) in [
        (app::key!("3"), Page::Live),
        (app::key!("1"), Page::Now),
        (app::key!("2"), Page::Change),
    ] {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        workspace.read_with(cx, |workspace, _| assert_eq!(workspace.page, page));
    }
}

#[gpui_kit::test]
async fn it_can_be_practised_without_any_configuration(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.start(None, size(px(1360.), px(3000.)), cx);
    click(window, "welcome-exercise", cx);
    cx.run_until_parked();
    let id = with_space(&workspace, cx, |space| {
        assert!(space.playback().is_some());
        space.id
    });
    for _ in 0..200 {
        click(window, "step", cx);
    }
    with_space(&workspace, cx, |space| {
        assert!(space.watch.as_ref().unwrap().is_finished());
    });
    // A saved review is not a way around a review of the cluster as it is now.
    workspace.update(cx, |workspace, cx| {
        workspace.turn_to(Page::Change, cx);
        workspace.approve(id, cx);
    });
    assert!(refusal(&workspace, cx).contains("保存した確認"));
    assert!(desk.records().is_empty());
}

#[gpui_kit::test]
async fn it_remembers_the_configuration_and_the_name(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.open(cx);
    review(window, &workspace, cx).await;
    click(window, "approve", cx);
    let (_, again) = desk.start(None, size(px(1360.), px(3000.)), cx);
    again.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.current().unwrap().title, "東京本番");
        assert_eq!(workspace.reviewer.read(cx).value().as_ref(), "Aoi");
    });
}

#[gpui_kit::test]
async fn a_configuration_with_a_mistake_is_explained(cx: &mut TestAppContext) {
    let desk = Desk::new();
    std::fs::write(desk.path("cutover.toml"), "schema = 1\nenvironmnt = []\n").unwrap();
    let (window, workspace) = desk.open(cx);
    appears(window, "welcome-open", cx).await;
    workspace.read_with(cx, |workspace, _| {
        assert!(workspace.current().is_none());
        let error = workspace.config_error.as_ref().unwrap();
        assert!(error.contains("environmnt"), "{error}");
    });
}

/// Laying out every page in the smallest window finds what only breaks there.
#[gpui_kit::test]
async fn every_page_fits_the_smallest_window(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let config = Some(desk.path("cutover.toml"));
    let (window, workspace) = desk.start(config, size(px(1080.), px(640.)), cx);
    let id = with_space(&workspace, cx, |space| space.id);
    workspace.update(cx, |workspace, cx| workspace.review(id, cx));
    cx.run_until_parked();
    workspace.update(cx, |workspace, cx| workspace.open_exercise(cx));
    cx.run_until_parked();
    for page in [Page::Now, Page::Change, Page::Live] {
        workspace.update(cx, |workspace, cx| workspace.turn_to(page, cx));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let right = window.bounds().size.width;
            for element in window.elements() {
                assert!(
                    element.bounds().right() <= right + px(1.),
                    "{page:?}: {:?} reaches {:?}",
                    element.path().last(),
                    element.bounds().right()
                );
            }
        })
        .unwrap();
    }
}
