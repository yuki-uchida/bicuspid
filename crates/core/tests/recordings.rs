//! Two real cutovers on a five-node cluster with real relays and 21 clients,
//! recorded with `cutover watch --save`. In `moved` the clients reached the
//! relays directly and got the GOAWAY; in `cut-off` they came through the shared
//! address, which stopped forwarding before the GOAWAY arrived.

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use cutover_core::{
    assess::Fate,
    live::{Fetched, LiveState},
    map::{self, Map, Role, State},
    recording::{Recorder, Recording},
    watch::{EventKind, Step, StepState, Watch},
};
use jiff::SignedDuration;

const MOVED: &str = include_str!("recordings/moved.jsonl");
const CUT_OFF: &str = include_str!("recordings/cut-off.jsonl");

fn play(recording: Recording) -> Watch {
    let mut states = recording.states.into_iter();
    let mut watch = Watch::new(states.next().unwrap(), recording.review.as_ref());
    assert!(!watch.is_finished());
    for state in states {
        watch.push(state);
    }
    watch
}

#[track_caller]
fn step(watch: &Watch, title: &str) -> Step {
    watch
        .steps()
        .into_iter()
        .find(|step| step.title.contains(title))
        .unwrap()
}

#[test]
fn clients_that_moved_are_told_from_clients_that_were_cut_off() {
    let moved = play(Recording::parse(MOVED).unwrap());
    assert!(moved.is_finished());
    assert_eq!(step(&moved, "main に接続").state, StepState::Done);
    // One of the 21 stayed until the timeout; the other relay stopped early.
    let left = step(&moved, "next のクライアントが移動");
    assert_eq!(left.state, StepState::DoneBadly);
    assert!(
        left.detail.contains("直前に 1 セッション"),
        "{}",
        left.detail
    );
    assert!(
        moved
            .events
            .iter()
            .any(|event| event.text == "moqt-relay-next-1 が停止（セッションはすべて移動済み）")
    );

    let cut_off = play(Recording::parse(CUT_OFF).unwrap());
    assert!(
        step(&cut_off, "main のクライアントが移動")
            .detail
            .contains("直前に 21 セッション")
    );
    assert_eq!(step(&cut_off, "next に接続").state, StepState::Doing);
    assert!(!cut_off.is_finished());
}

#[test]
fn without_session_counts_nobody_claims_that_clients_moved() {
    let mut recording = Recording::parse(CUT_OFF).unwrap();
    for state in &mut recording.states {
        state.sessions = Fetched::Unavailable("権限がありません".into());
    }
    let watch = play(recording);
    assert_eq!(
        step(&watch, "main のクライアントが移動").state,
        StepState::Unknown
    );
    assert_eq!(step(&watch, "next に接続").state, StepState::Unknown);
    assert!(watch.is_finished());
}

#[test]
fn a_recording_that_was_cut_short_still_opens() {
    let short = &MOVED[..MOVED.len() - 40];
    assert_eq!(
        Recording::parse(short).unwrap().states.len() + 1,
        Recording::parse(MOVED).unwrap().states.len()
    );
    assert!(Recording::parse(short).unwrap().is_cut_short);
    assert!(!Recording::parse(MOVED).unwrap().is_cut_short);
    assert!(Recording::parse("").is_err());
    assert!(Recording::parse("{}").is_err());
}

#[test]
fn a_recording_holds_no_secret() {
    for text in [MOVED, CUT_OFF] {
        // The marks replace every value of a Secret and of a token variable.
        assert!(text.contains("‹非表示:"));
        assert!(!text.contains("eyJ") && !text.contains("PRIVATE KEY"));
    }
}

#[test]
fn the_map_follows_a_cutover() {
    let recording = Recording::parse(MOVED).unwrap();
    let relays = |map: &Map, group: &str| -> Vec<State> {
        map.groups
            .iter()
            .find(|candidate| candidate.name == group)
            .unwrap()
            .relays
            .iter()
            .map(|relay| relay.state)
            .collect()
    };
    let role = |map: &Map, group: &str| {
        map.groups
            .iter()
            .find(|candidate| candidate.name == group)
            .unwrap()
            .role
    };

    let first = Map::now(&recording.states[0]);
    assert_eq!(
        (role(&first, "next"), role(&first, "main")),
        (Role::Serving, Role::Standby)
    );
    assert_eq!(
        first.summary(),
        "新しい接続は next（2 台） が受けています。main（2 台） は待機中です。接続中のセッションは合わせて 21 です。"
    );

    let planned = Map::planned(recording.review.as_ref().unwrap());
    assert_eq!(
        planned.shared.as_ref().unwrap().target.as_deref(),
        Some("main")
    );
    assert_eq!(relays(&planned, "next"), [State::Planned(Fate::Drains); 2]);
    assert_eq!(relays(&planned, "main"), [State::Planned(Fate::Keeps); 2]);
    assert_eq!(
        (role(&planned, "next"), role(&planned, "main")),
        (Role::Stopped, Role::Serving)
    );

    assert!(
        recording
            .states
            .iter()
            .any(|state| relays(&Map::now(state), "next").contains(&State::Draining))
    );
    let last = Map::now(recording.states.last().unwrap());
    assert!(relays(&last, "next").is_empty());
    assert_eq!(role(&last, "main"), Role::Serving);
}

#[test]
fn nodes_show_their_relay_or_that_they_are_free() {
    let state = Recording::parse(MOVED).unwrap().states.pop().unwrap();
    let Fetched::Known(places) = map::places(&state) else {
        panic!("nodes are in the recording")
    };
    assert_eq!(
        places
            .iter()
            .filter(|place| place.relays.len() == 1)
            .count(),
        2
    );
    assert_eq!(places.iter().filter(|place| place.free).count(), 2);
    let services = map::services(&state);
    assert!(
        services
            .iter()
            .any(|service| service.name == "redis" && service.ready == 1 && service.wanted == 1)
    );
}

/// The last look of `moved`, `secs` later and changed.
fn later(watch: &Watch, secs: i64, change: impl FnOnce(&mut LiveState)) -> LiveState {
    let mut state = watch.last.clone();
    state.taken_at += SignedDuration::from_secs(secs);
    change(&mut state);
    state
}

const PULL: &str = "ImagePullBackOff: Back-off pulling image \"ghcr.io/x/relay:1\": ErrImagePull: rpc error: code = NotFound";

fn break_relay(state: &mut LiveState) {
    let pod = state
        .pods
        .iter_mut()
        .find(|pod| pod.name == "moqt-relay-0")
        .unwrap();
    pod.ready = false;
    pod.problem = Some(PULL.into());
}

#[test]
fn trouble_after_the_end_is_not_taken_for_the_change() {
    let mut watch = play(Recording::parse(MOVED).unwrap());
    let end = watch.finished_at.unwrap();
    // At night most clients leave on their own.
    watch.push(later(&watch, 3600, |state| {
        let Fetched::Known(sessions) = &mut state.sessions else {
            panic!("sessions are in the recording")
        };
        for relay in sessions.values_mut() {
            relay.client_sessions = 0;
        }
    }));
    assert!(watch.is_finished(), "{:?}", watch.steps());

    watch.push(later(&watch, 2, break_relay));
    assert!(!watch.is_finished());
    assert_eq!(watch.finished_at, Some(end));
    let ready = step(&watch, "main が全台 Ready");
    assert_eq!(ready.state, StepState::Problem);
    assert_eq!(ready.detail, "moqt-relay-0: イメージを取得できません");
}

#[test]
fn a_change_on_top_of_the_reviewed_one_is_told_from_waiting_for_it() {
    let recording = Recording::parse(MOVED).unwrap();
    let before = recording.states[0].objects.clone();
    let mut watch = play(recording);
    assert_eq!(step(&watch, "変更を適用").state, StepState::Done);
    watch.push(later(&watch, 2, |state| state.objects = before));
    assert!(!watch.is_finished());
    assert_eq!(step(&watch, "変更を適用").state, StepState::Problem);
    // Nor does the change look as if nobody had moved.
    assert_eq!(step(&watch, "main に接続").state, StepState::Done);
}

#[test]
fn a_problem_is_told_once_and_in_short() {
    let mut watch = play(Recording::parse(MOVED).unwrap());
    let known = watch.events.len();
    watch.push(later(&watch, 2, break_relay));
    // The two reasons take turns every few minutes.
    for reason in ["ErrImagePull: rpc error", PULL] {
        watch.push(later(&watch, 60, |state| {
            let pod = state.pods.iter_mut().find(|pod| pod.name == "moqt-relay-0");
            pod.unwrap().problem = Some(reason.into());
        }));
    }
    let told: Vec<&str> = watch.events[known..]
        .iter()
        .map(|event| event.text.as_str())
        .collect();
    assert_eq!(
        told,
        [
            "moqt-relay-0 が Ready でなくなった",
            "moqt-relay-0: イメージを取得できません"
        ]
    );
}

#[test]
fn a_relay_that_never_ran_lost_no_clients() {
    let new_pod = |state: &mut LiveState, ready: bool| {
        let mut pod = state.pods[0].clone();
        (pod.name, pod.uid) = ("moqt-relay-next-7".into(), "new".into());
        (pod.component, pod.relay_group) = (Some("relay".into()), Some("next".into()));
        pod.ready = ready;
        state.pods.push(pod);
    };
    let ends = |ready: bool, gap: i64| {
        let mut watch = play(Recording::parse(MOVED).unwrap());
        watch.push(later(&watch, gap, |state| new_pod(state, ready)));
        let gone = later(&watch, 2, |state| {
            state.pods.retain(|pod| pod.uid != "new");
        });
        watch.push(gone).last().unwrap().clone()
    };
    let never = ends(false, 2);
    assert_eq!(never.kind, EventKind::Progress);
    assert!(never.text.contains("一度も Ready になっていない"));
    // It may have run while nobody looked.
    for (ready, gap) in [(true, 2), (false, 600)] {
        let event = ends(ready, gap);
        assert_eq!(event.kind, EventKind::Problem);
        assert!(event.text.contains("不明"), "{}", event.text);
    }
}

#[test]
fn a_new_change_starts_with_an_empty_page() {
    let recording = Recording::parse(MOVED).unwrap();
    let review = recording.review.clone();
    let mut watch = play(recording);
    assert!(!watch.events.is_empty());
    watch.expect(review.as_ref());
    assert!(watch.events.is_empty());
}

#[test]
fn a_watch_nobody_ends_does_not_fill_the_disk() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("seen.jsonl");
    let mut watch = play(Recording::parse(MOVED).unwrap());
    watch.last.objects = Default::default();
    let mut recorder = Recorder::create(&path, None).unwrap();
    recorder.add(&watch.last, true).unwrap();
    // Three hours, and then something happens.
    let mut look = |change: fn(&mut LiveState)| {
        let state = later(&watch, 2, change);
        let eventful = !watch.push(state).is_empty();
        recorder.add(&watch.last, eventful).unwrap();
        watch.last.taken_at
    };
    let mut quiet = look(|_| {});
    for _ in 0..5400 {
        quiet = look(|_| {});
    }
    let trouble = look(break_relay);
    let last = (0..200).map(|_| look(|_| {})).last().unwrap();
    drop(recorder);

    let seen = Recording::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(seen.states.len() < 400, "{}", seen.states.len());
    // The moment itself is complete, and so is the end.
    let at: Vec<_> = seen.states.iter().map(|state| state.taken_at).collect();
    let index = at.iter().position(|at| *at == trouble).unwrap();
    assert_eq!(at[index - 1], quiet);
    assert_eq!(at[index + 1], trouble + SignedDuration::from_secs(2));
    assert_eq!(*at.last().unwrap(), last);
}
