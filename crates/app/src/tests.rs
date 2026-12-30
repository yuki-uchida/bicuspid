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

use bicuspid_core::{
    collect::InputDigest,
    config::Terraform,
    exec::Tools,
    live::Fetched,
    recording::{FILE_NAME, Recording},
    tf::{self, Plan},
    watch::Sample,
};
use gpui_kit::base::Root;
use gpui_kit::component::slider::SliderEvent;
use gpui_kit::test::{TestAppContextExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::*;
use jiff::Timestamp;
use serde_json::{Value, json};

use crate::{
    app::{self, Page, Start, Workspace},
    live::{points, stretches},
    settings::Home,
    space::{Space, Tape},
    stage::Look,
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
            at.join("bicuspid.toml"),
            "schema = 1\n[[environment]]\nname = \"production\"\nlabel = \"東京本番\"\n\
             production = true\ncontext = \"gke\"\nnamespace = \"moqt\"\nrelease = \"moqt\"\n\
             chart = \"chart\"\nvalues = [\"next.yaml\"]\n\
             [environment.load]\nsource = \"moq-wasm\"\n",
        )
        .unwrap();
        let desk = Self { folder };
        desk.release("before.yaml", 9);
        desk
    }

    /// What `helm status` answers once this is applied.
    fn release(&self, manifest: &str, revision: u64) {
        let manifest = std::fs::read_to_string(self.path(manifest)).unwrap();
        self.change("status.json", |status| {
            status["version"] = json!(revision);
            status["manifest"] = json!(manifest);
        });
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
        self.release("after.yaml", 10);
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
            let objects = objects["items"].as_array_mut().unwrap();
            objects.retain(|object| !old(&object["metadata"]["name"]));
            for object in objects {
                if object["metadata"]["name"] != "moqt-relay" {
                    continue;
                }
                match object["kind"].as_str().unwrap() {
                    "StatefulSet" => {
                        object["spec"]["replicas"] = json!(0);
                        object["metadata"]["generation"] = json!(7);
                        object["status"]["observedGeneration"] = json!(7);
                    }
                    _ => object["spec"]["selector"]["moq-wasm.io/relay-group"] = json!("next"),
                }
            }
        });
    }

    fn open(&self, cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<Workspace>) {
        let config = Some(self.path("bicuspid.toml"));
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

fn shows(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) -> bool {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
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
    // News is there at once, so that it would cover what is clicked next.
    cx.update(|cx| cx.set_reduce_motion(true));
    review(window, &workspace, cx).await;
    click(window, "approve", cx);
    appears(window, "go-live", cx).await;

    let records = desk.records();
    assert_eq!(records.len(), 4);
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
        let states = &space.playback().unwrap().recording.states;
        assert_eq!(states.last().unwrap().release.revision, 11);
    });
}

fn recording(desk: &Desk) -> Recording {
    let records = desk.records();
    let path = records.iter().rfind(|path| path.ends_with(FILE_NAME));
    Recording::parse(&std::fs::read_to_string(path.unwrap()).unwrap()).unwrap()
}

#[gpui_kit::test]
async fn a_watch_goes_on_after_the_window_was_closed(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.open(cx);
    review(window, &workspace, cx).await;
    click(window, "approve", cx);
    // Another window leaves the recording alone.
    let (other, second) = desk.start(None, size(px(1360.), px(3000.)), cx);
    with_space(&second, cx, |space| assert!(space.unfinished.is_none()));
    for (window, workspace) in [(window, workspace), (other, second)] {
        drop(workspace);
        cx.update_window(window.into(), |_, window, _| window.remove_window())
            .unwrap();
    }
    cx.run_until_parked();
    assert!(recording(&desk).ended.is_none());

    // The change goes through while nobody watches.
    desk.apply();
    let (window, workspace) = desk.start(None, size(px(1360.), px(3000.)), cx);
    workspace.update(cx, |workspace, cx| workspace.turn_to(Page::Live, cx));
    click(window, "resume", cx);
    cx.run_until_parked();
    click(window, "refresh", cx);
    cx.run_until_parked();
    with_space(&workspace, cx, |space| {
        let watch = space.watch.as_ref().unwrap();
        assert!(watch.finished_at.is_some(), "{:?}", watch.steps());
        assert!(space.follow.is_some() && space.unfinished.is_none());
    });
    click(window, "stop-follow", cx);
    let recording = recording(&desk);
    assert!(recording.ended.is_some());
    assert_eq!(recording.gaps.len(), 1);
}

#[gpui_kit::test]
async fn an_unfinished_watch_is_not_dropped_unasked(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.open(cx);
    review(window, &workspace, cx).await;
    click(window, "approve", cx);
    let first = with_space(&workspace, cx, |space| {
        let command = &space
            .reviewed
            .ready()
            .unwrap()
            .record
            .as_ref()
            .unwrap()
            .command;
        assert!(command.starts_with("find -L ") && command.contains(" --quiet -c "));
        space.follow.as_ref().unwrap().folder.clone()
    });

    // The command stops being good when a file changes, and is good again after.
    let stale = |text: &str, cx: &mut TestAppContext| {
        std::fs::write(desk.path("next.yaml"), text).unwrap();
        click(window, "refresh", cx);
        cx.run_until_parked();
        with_space(&workspace, cx, |space| {
            space.reviewed.ready().unwrap().stale.clone()
        })
    };
    let told = stale("# after\nmore: true\n", cx).unwrap();
    assert!(told.contains("next.yaml が変わりました"), "{told}");
    assert!(!shows(window, "go-live", cx));
    assert_eq!(stale("# after\n", cx), None);
    assert!(shows(window, "go-live", cx));

    // A second review, before anything was applied. A folder is named by the second.
    std::thread::sleep(Duration::from_millis(1100));
    let id = with_space(&workspace, cx, |space| space.id);
    workspace.update(cx, |workspace, cx| workspace.review(id, cx));
    cx.run_until_parked();
    assert!(accept_all(window, cx) > 0);
    click(window, "approve", cx);
    with_space(&workspace, cx, |space| {
        let reviewed = space.reviewed.ready().unwrap();
        assert!(reviewed.record.is_none() && reviewed.replaces);
        // The page of the first change still speaks of the first one.
        assert!(space.watched.is_some());
        assert_eq!(space.follow.as_ref().unwrap().folder, first);
    });
    click(window, "approve", cx);
    with_space(&workspace, cx, |space| {
        assert!(space.reviewed.ready().unwrap().record.is_some());
        assert_ne!(space.follow.as_ref().unwrap().folder, first);
    });
    let text = std::fs::read_to_string(first.join(FILE_NAME)).unwrap();
    let ended = Recording::parse(&text).unwrap().ended.unwrap();
    assert!(ended.contains("次の変更"), "{ended}");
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
    let config = std::fs::read_to_string(desk.path("bicuspid.toml")).unwrap();
    std::fs::write(
        desk.path("bicuspid.toml"),
        config + "[environment.terraform]\ndir = \"infra\"\nlog = \"apply.jsonl\"\n",
    )
    .unwrap();
    let log = include_str!("../../core/tests/terraform/apply-failed.jsonl");
    std::fs::write(desk.path("apply.jsonl"), log).unwrap();
    let (window, workspace) = desk.open(cx);
    // Nor before Bicuspid was opened.
    with_space(&workspace, cx, |space| assert!(space.progress().is_none()));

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
    let config = std::fs::read_to_string(desk.path("bicuspid.toml")).unwrap();
    std::fs::write(
        desk.path("bicuspid.toml"),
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
    std::fs::write(desk.path("bicuspid.toml"), "schema = 1\nenvironmnt = []\n").unwrap();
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
    let config = Some(desk.path("bicuspid.toml"));
    let (window, workspace) = desk.start(config, size(px(1080.), px(640.)), cx);
    let id = with_space(&workspace, cx, |space| space.id);
    let fits = |cx: &mut TestAppContext, page: Page| {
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
    };
    let pages = [Page::Now, Page::Change, Page::Live];
    let all = |cx: &mut TestAppContext| {
        for look in Look::ALL {
            workspace.update(cx, |workspace, cx| workspace.set_look(look, cx));
            for page in pages {
                fits(cx, page);
            }
        }
    };
    all(cx);
    // While a change is followed, with its command on the screen.
    workspace.update(cx, |workspace, cx| workspace.review(id, cx));
    cx.run_until_parked();
    let name = workspace.read_with(cx, |workspace, _| workspace.reviewer.clone());
    cx.update_window(window.into(), |_, window, cx| {
        name.update(cx, |input, cx| input.set_value("Aoi", window, cx));
    })
    .unwrap();
    workspace.update(cx, |workspace, cx| {
        for finding in 0..20 {
            workspace.accept(id, finding, cx);
        }
        workspace.approve(id, cx);
    });
    with_space(&workspace, cx, |space| assert!(space.follow.is_some()));
    all(cx);
    workspace.update(cx, |workspace, cx| workspace.open_exercise(cx));
    cx.run_until_parked();
    all(cx);
    let plan = plan(&desk);
    workspace.update(cx, |workspace, cx| workspace.open_file(&plan, cx));
    cx.run_until_parked();
    all(cx);
}

/// A saved review of a Terraform plan.
fn plan(desk: &Desk) -> PathBuf {
    let plan = Plan::parse(include_str!("../../core/tests/terraform/plan.json")).unwrap();
    let snapshot = tf::Snapshot {
        schema: 2,
        taken_at: plan.planned_at.unwrap(),
        environment: "test".to_owned(),
        title: "検証".to_owned(),
        production: false,
        settings: Terraform {
            dir: "infra".into(),
            plan: None,
            log: None,
        },
        digest: InputDigest {
            path: "tfplan".into(),
            sha256: String::new(),
        },
        plan,
        live: Fetched::Unavailable("検証".to_owned()),
        is_latest: Fetched::Known(true),
        is_fresh: true,
    };
    let path = desk.path("plan.json");
    std::fs::write(&path, serde_json::to_string(&snapshot).unwrap()).unwrap();
    path
}

#[gpui_kit::test]
async fn the_chosen_picture_stays(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let size = size(px(1360.), px(3000.));
    let (window, workspace) = desk.start(None, size, cx);
    click(window, "welcome-exercise", cx);
    cx.run_until_parked();
    for (index, look) in Look::ALL.into_iter().enumerate() {
        for page in [Page::Now, Page::Change, Page::Live] {
            workspace.update(cx, |workspace, cx| workspace.turn_to(page, cx));
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.within("look").click(index, cx);
            })
            .unwrap();
            workspace.read_with(cx, |workspace, _| assert_eq!(workspace.look(), look));
            let is_drawn = shows(window, "stage", cx);
            assert_eq!(is_drawn, look != Look::List, "{page:?} {look:?}");
            // Whatever is drawn tells more when somebody clicks on it.
            // A Pod lies on its group or its node, which is not meant.
            if is_drawn {
                click(window, r#"Pod("shop-web-green-6b657774c-cwjrm")"#, cx);
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    let panel = window.find("panel");
                    assert_eq!(
                        panel.label(),
                        Some("shop-web-green-6b657774c-cwjrm"),
                        "{page:?} {look:?}"
                    );
                    window.click("close-panel", cx);
                })
                .unwrap();
                assert!(!shows(window, "panel", cx));
            }
        }
    }
    workspace.update(cx, |workspace, cx| workspace.set_look(Look::List, cx));
    let (_, again) = desk.start(None, size, cx);
    again.read_with(cx, |workspace, _| {
        assert_eq!(workspace.look(), Look::List);
    });
}

#[gpui_kit::test]
async fn the_moments_of_a_change_follow_each_other(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.start(None, size(px(1360.), px(3000.)), cx);
    click(window, "welcome-exercise", cx);
    cx.run_until_parked();
    workspace.update(cx, |workspace, cx| workspace.turn_to(Page::Change, cx));
    // Only what nobody has seen yet calls itself expected.
    for (beat, is_expected) in [(0usize, false), (1, false), (3, true), (2, true)] {
        click(window, ("beat", beat), cx);
        workspace.read_with(cx, |workspace, _| assert_eq!(workspace.beat, Some(beat)));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for id in [r#"Pod("shop-web-green-6b657774c-cwjrm")"#, "Clients"] {
                let part = window.find(id);
                let label = part.label().unwrap();
                assert_eq!(label.contains("（予想）"), is_expected, "{beat} {label}");
            }
        })
        .unwrap();
    }

    click(window, "tour", cx);
    let mut seen = Vec::new();
    workspace.update(cx, |workspace, _| {
        // From where somebody stopped, until there is no next one.
        while let Some(since) = workspace.tour {
            seen.push(workspace.beat.unwrap());
            workspace.advance_tour();
            assert_eq!(workspace.beat, seen.last().copied(), "too early");
            workspace.tour = since.checked_sub(Duration::from_secs(5));
            workspace.advance_tour();
        }
    });
    assert_eq!(seen, [2, 3]);
    // At the end it starts over.
    click(window, "tour", cx);
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(workspace.beat, Some(0));
        assert!(workspace.tour.is_some());
    });
}

#[gpui_kit::test]
async fn the_slider_goes_to_any_moment(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.start(None, size(px(1360.), px(3000.)), cx);
    click(window, "welcome-exercise", cx);
    cx.run_until_parked();
    workspace.update(cx, |workspace, cx| workspace.turn_to(Page::Live, cx));
    let slider = workspace.read_with(cx, |workspace, _| workspace.slider.clone());
    let last = with_space(&workspace, cx, |space| {
        space.playback().unwrap().length() - 1
    });
    for at in [last, 3, 0] {
        slider.update(cx, |_, cx| {
            cx.emit(SliderEvent::Change((at as f32).into()));
        });
        shows(window, "stage", cx);
        with_space(&workspace, cx, |space| {
            assert_eq!(space.playback().unwrap().at, at);
        });
        slider.read_with(cx, |slider, _| {
            assert_eq!(slider.value().end(), at as f32);
            assert_eq!(slider.max_value(), last as f32);
        });
    }
}

#[gpui_kit::test]
async fn the_pictures_stand_still_when_asked(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, _) = desk.open(cx);
    // Whatever this machine is set to.
    cx.update(|cx| cx.set_reduce_motion(false));
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_action(Box::new(app::ToggleMotion), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| cx.reduce_motion()));
    // Also after the next start.
    cx.update(|cx| cx.set_reduce_motion(false));
    desk.start(None, size(px(1360.), px(3000.)), cx);
    assert!(cx.update(|cx| cx.reduce_motion()));
}

#[gpui_kit::test]
async fn a_plan_is_a_picture_with_every_resource(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (window, workspace) = desk.start(None, size(px(1360.), px(3000.)), cx);
    let plan = plan(&desk);
    workspace.update(cx, |workspace, cx| {
        workspace.open_file(&plan, cx);
        workspace.turn_to(Page::Change, cx);
    });
    cx.run_until_parked();
    for address in [
        "google_container_cluster.shop",
        "google_container_node_pool.web",
        "google_sql_database_instance.app",
    ] {
        appears(window, ElementId::Name(address.into()), cx).await;
    }
    let pool = ElementId::Name("google_container_node_pool.web".into());
    assert!(!shows(window, "site-panel", cx));
    click(window, pool.clone(), cx);
    assert!(shows(window, "site-panel", cx));
    click(window, pool, cx);
    assert!(!shows(window, "site-panel", cx));
}

/// Nobody looked from second 10 to 20, and nobody could count from 24 to 28.
#[test]
fn the_chart_has_no_line_where_nothing_was_read() {
    let at = |second| Timestamp::from_second(second).unwrap();
    let sample = |second, count: Option<u64>| Sample {
        at: at(second),
        groups: count
            .map(|count| ("main".to_owned(), count))
            .into_iter()
            .collect(),
    };
    let samples = [
        sample(0, Some(5)),
        sample(10, Some(5)),
        sample(20, Some(7)),
        sample(24, None),
        sample(28, Some(7)),
        sample(30, Some(7)),
    ];
    let points = points(&samples, &[(at(10), at(20))]);
    assert_eq!(
        stretches(&points, "main"),
        [(at(0), at(10)), (at(20), at(22)), (at(28), at(30))]
    );
}
