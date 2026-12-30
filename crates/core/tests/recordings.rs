//! Two real cutovers on a five-node cluster with real relays and 21 clients,
//! recorded with `bicuspid watch --save`. In `moved` the clients reached the
//! relays directly and got the GOAWAY; in `cut-off` they came through the shared
//! address, which stopped forwarding before the GOAWAY arrived.

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use bicuspid_core::{
    assess::Fate,
    live::{Count, Fetched, LiveState},
    map::{self, Map, Role, State},
    object::ObjectId,
    recording::{self, Recorder, Recording, is_unfinished},
    watch::{EventKind, Gap, Step, StepState, Watch},
};
use jiff::SignedDuration;
use std::collections::BTreeMap;

const MOVED: &str = include_str!("recordings/moved.jsonl");
const CUT_OFF: &str = include_str!("recordings/cut-off.jsonl");

fn set(name: &str) -> ObjectId {
    ObjectId::new("StatefulSet", name)
}

fn play(recording: Recording) -> Watch {
    let first = Watch::new(recording.states[0].clone(), recording.review.as_ref());
    assert!(!first.is_finished());
    recording.watch().unwrap()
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
    assert_eq!(step(&moved, "moqt-relay に移る").state, StepState::Done);
    // One of the 21 stayed until the timeout; the other relay stopped early.
    let left = step(&moved, "moqt-relay-next のセッションが移動");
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
        step(&cut_off, "moqt-relay のセッションが移動")
            .detail
            .contains("直前に 21 セッション")
    );
    assert_eq!(
        step(&cut_off, "moqt-relay-next に移る").state,
        StepState::Doing
    );
    assert!(!cut_off.is_finished());
}

#[test]
fn without_session_counts_nobody_claims_that_clients_moved() {
    let mut recording = Recording::parse(CUT_OFF).unwrap();
    for state in &mut recording.states {
        state.load.as_mut().unwrap().counts = Fetched::Unavailable("権限がありません".into());
    }
    let watch = play(recording);
    assert_eq!(
        step(&watch, "moqt-relay のセッションが移動").state,
        StepState::Unknown
    );
    assert_eq!(
        step(&watch, "moqt-relay-next に移る").state,
        StepState::Unknown
    );
    assert!(watch.is_finished());
}

#[test]
fn a_recording_that_was_cut_short_still_opens() {
    let whole = Recording::parse(MOVED).unwrap();
    assert!(whole.ended.is_some());
    // Bicuspid was closed: the last line is a look like the others.
    let closed = &MOVED[..MOVED.rfind("{\"ended\"").unwrap()];
    let recording = Recording::parse(closed).unwrap();
    assert_eq!(recording.states, whole.states);
    assert!(recording.ended.is_none());
    // It was killed while it wrote.
    let recording = Recording::parse(&closed[..closed.len() - 40]).unwrap();
    assert_eq!(recording.states.len() + 1, whole.states.len());
    assert!(recording.ended.is_none());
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
    let (main, next) = (set("moqt-relay"), set("moqt-relay-next"));
    let states = |map: &Map, id: &ObjectId| -> Vec<State> {
        let pods = &map.group(id).unwrap().pods;
        pods.iter().map(|pod| pod.state).collect()
    };
    let role = |map: &Map, id: &ObjectId| map.group(id).unwrap().role;

    let first = Map::now(&recording.states[0]);
    assert_eq!(
        (role(&first, &next), role(&first, &main)),
        (Role::Serving, Role::Standby)
    );
    assert_eq!(
        first.summary(),
        "外からの接続は moqt-relay-next（2 台）が受けています。moqt-relay（2 台）は待機中です。いまは合わせて 21 セッションです。"
    );

    let planned = Map::planned(recording.review.as_ref().unwrap());
    assert_eq!(planned.entries[0].targets, [main.clone()].into());
    assert_eq!(states(&planned, &next), [State::Planned(Fate::Stops); 2]);
    assert_eq!(states(&planned, &main), [State::Planned(Fate::Keeps); 2]);
    assert_eq!(
        (role(&planned, &next), role(&planned, &main)),
        (Role::Stopped, Role::Serving)
    );

    assert!(
        recording
            .states
            .iter()
            .any(|state| states(&Map::now(state), &next).contains(&State::Draining))
    );
    let last = Map::now(recording.states.last().unwrap());
    assert!(states(&last, &next).is_empty());
    assert_eq!(role(&last, &main), Role::Serving);
}

#[test]
fn nodes_show_their_relay_or_that_they_are_free() {
    let state = Recording::parse(MOVED).unwrap().states.pop().unwrap();
    let Fetched::Known(places) = map::places(&state) else {
        panic!("nodes are in the recording")
    };
    let main = set("moqt-relay");
    let on = |node: &str| -> Vec<&str> {
        let place = places.iter().find(|place| place.node == node).unwrap();
        place.pods.iter().map(|(pod, _)| pod.as_str()).collect()
    };
    let relays = state.pods_of(&main).map(|pod| pod.node.as_deref().unwrap());
    for node in relays {
        assert!(on(node).iter().any(|pod| pod.starts_with("moqt-relay-")));
    }
    assert_eq!(places.iter().filter(|place| place.free).count(), 1);
    let redis = Map::now(&state);
    let redis = redis
        .group(&ObjectId::new("Deployment", "moqt-redis"))
        .unwrap();
    assert_eq!((redis.role, redis.ready()), (Role::Internal, 1));
}

/// The last look of `moved`, `secs` later and changed.
fn later(watch: &Watch, secs: i64, change: impl FnOnce(&mut LiveState)) -> LiveState {
    let mut state = watch.last.clone();
    state.taken_at += SignedDuration::from_secs(secs);
    change(&mut state);
    state
}

fn counts(state: &mut LiveState) -> &mut BTreeMap<String, Count> {
    match &mut state.load.as_mut().unwrap().counts {
        Fetched::Known(counts) => counts,
        Fetched::Unavailable(_) => panic!("counts are in the recording"),
    }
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
        counts(state).values_mut().for_each(|count| count.value = 0);
    }));
    assert!(watch.is_finished(), "{:?}", watch.steps());

    watch.push(later(&watch, 2, break_relay));
    assert!(!watch.is_finished());
    assert_eq!(watch.finished_at, Some(end));
    let disturbed = watch.disturbed_at.unwrap();
    assert!(disturbed > end);
    let ready = step(&watch, "moqt-relay が全台 Ready");
    assert_eq!(ready.state, StepState::Problem);
    assert_eq!(ready.detail, "moqt-relay-0: イメージを取得できません");

    // It recovers, and that it happened stays.
    let whole = play(Recording::parse(MOVED).unwrap()).last;
    watch.push(later(&watch, 30, |state| state.pods = whole.pods));
    assert!(watch.is_finished());
    assert_eq!(watch.disturbed_at, Some(disturbed));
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
    assert_eq!(step(&watch, "moqt-relay に移る").state, StepState::Done);
}

/// Helm applied `content` as `revision`.
fn applied(state: &mut LiveState, revision: u64, content: &str) {
    state.release.revision = revision;
    state.release.content = Some(content.to_owned());
}

#[test]
fn a_revision_nobody_reviewed_is_not_waiting() {
    let recording = Recording::parse(MOVED).unwrap();
    let review = recording.review.as_ref().unwrap();
    let reviewed = review.after.fingerprint();
    let end = recording.states.last().unwrap().clone();
    let mut watch = Watch::new(recording.states[0].clone(), Some(review));
    let revision = watch.last.release.revision;
    assert_eq!(step(&watch, "変更を適用").state, StepState::Waiting);

    watch.push(later(&watch, 2, |state| applied(state, revision + 1, "x")));
    let apply = step(&watch, "変更を適用");
    assert_eq!(apply.state, StepState::Problem);
    assert!(apply.detail.contains("確認した変更と違います"));
    assert_eq!(watch.events.last().unwrap().kind, EventKind::Problem);

    // Then the reviewed one, which does not undo that.
    watch.push(later(&watch, 60, |state| {
        *state = LiveState {
            taken_at: state.taken_at,
            ..end
        };
        applied(state, revision + 2, &reviewed);
    }));
    assert_eq!(step(&watch, "変更を適用").state, StepState::Done);
    let earlier = step(&watch, "確認していない適用");
    assert_eq!(earlier.state, StepState::DoneBadly);
    assert!(earlier.detail.contains(&(revision + 1).to_string()));

    // The relays are as reviewed, and the rest of the release is not.
    watch.push(later(&watch, 2, |state| applied(state, revision + 3, "y")));
    assert_eq!(step(&watch, "変更を適用").state, StepState::Problem);
}

#[test]
fn a_time_nobody_looked_is_told() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("seen.jsonl");
    let mut watch = play(Recording::parse(MOVED).unwrap());
    let mut recorder = Recorder::create(&path, None).unwrap();
    recorder.add(&watch.last, true).unwrap();
    let gap = Gap {
        since: watch.last.taken_at,
        reason: "接続できません\nstderr".into(),
    };
    let created = gap.since + SignedDuration::from_secs(3);
    watch.lose(gap.clone());
    recorder.lose(&gap).unwrap();
    watch.push(later(&watch, 83, |state| {
        let mut pod = state.pods[0].clone();
        (pod.name, pod.uid) = ("moqt-relay-9".into(), "new".into());
        (pod.ready, pod.created_at) = (false, Some(created));
        state.pods.push(pod);
    }));
    recorder.add(&watch.last, true).unwrap();
    recorder.finish("終わり").unwrap();

    // The replay tells the same as the live view did.
    let recording = Recording::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let events = recording.watch().unwrap().events;
    assert_eq!(events, watch.events[watch.events.len() - 2..]);
    assert_eq!(events[0].at, gap.since);
    assert_eq!(
        events[0].text,
        "ここから 83 秒間は見ていません（接続できません）"
    );
    // With the time of the cluster, not of the look that found it.
    assert_eq!(events[1].at, created);
}

#[test]
fn a_slow_answer_is_a_time_nobody_looked() {
    let mut watch = play(Recording::parse(MOVED).unwrap());
    let since = watch.last.taken_at;
    let after = |secs| since + SignedDuration::from_secs(secs);
    assert_eq!(watch.missed(after(11), 2), None);
    let gap = watch.missed(after(27), 2).unwrap();
    assert_eq!(gap.since, since);
    // The reason an error gave says more.
    watch.lose(gap);
    assert_eq!(watch.missed(after(27), 2), None);
}

#[test]
fn a_watch_goes_on_after_bicuspid_was_closed() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join(recording::FILE_NAME);
    assert!(!is_unfinished(folder.path()));
    let whole = Recording::parse(MOVED).unwrap();
    let mut recorder = Recorder::create(&path, whole.review.as_ref()).unwrap();
    recorder.add(&whole.states[0], true).unwrap();
    // Not while another window writes it.
    assert!(!is_unfinished(folder.path()));
    assert!(Recorder::resume(folder.path()).is_err());
    drop(recorder);
    assert!(is_unfinished(folder.path()));
    // It was killed while it wrote.
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("{\"taken_at\":\"2026");
    std::fs::write(&path, text).unwrap();

    let (mut recorder, recording) = Recorder::resume(folder.path()).unwrap();
    assert_eq!(recording.review, whole.review);
    assert_eq!(recording.states, whole.states[..1]);
    for state in &whole.states[1..] {
        recorder.add(state, true).unwrap();
    }
    recorder.finish("終わり").unwrap();
    assert!(!is_unfinished(folder.path()));
    let again = Recording::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(again.states, whole.states);
    assert!(again.watch().unwrap().is_finished());
}

/// Redis keeps what the relay before it wrote until the new one registers.
#[test]
fn the_count_of_an_earlier_pod_is_not_counted_twice() {
    let watch = play(Recording::parse(MOVED).unwrap());
    let main = set("moqt-relay");
    let all = watch.last.total_load(&main).unwrap();
    let mine = |state: &LiveState| {
        let pod = state.pods.iter().find(|pod| pod.name == "moqt-relay-0");
        state.load_of(pod.unwrap())
    };
    let gone = mine(&watch.last).unwrap();
    assert!(gone > 0);
    let replaced = |ready: bool| {
        later(&watch, 2, |state| {
            let now = state.taken_at;
            let pod = state.pods.iter_mut().find(|pod| pod.name == "moqt-relay-0");
            let pod = pod.unwrap();
            (pod.created_at, pod.ready) = (Some(now), ready);
        })
    };
    assert_eq!(replaced(false).total_load(&main), Some(all - gone));
    // It runs, and has not said how many it has.
    assert_eq!(replaced(true).total_load(&main), None);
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
        pod.workload = Some(set("moqt-relay-next"));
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

/// The relays went while Bicuspid was closed. All clients moved in time, and
/// nobody saw it.
#[test]
fn what_happened_in_a_gap_is_not_guessed() {
    let recording = Recording::parse(MOVED).unwrap();
    let last = recording.states.len() - 1;
    let seen = recording
        .states
        .iter()
        .rposition(|state| state.pods_of(&set("moqt-relay-next")).count() == 2)
        .unwrap();
    let mut watch = Watch::new(recording.states[0].clone(), recording.review.as_ref());
    for state in &recording.states[1..=seen] {
        watch.push(state.clone());
    }
    let since = watch.last.taken_at;
    watch.lose(Gap {
        since,
        reason: "Bicuspid が動いていませんでした".into(),
    });
    let mut state = recording.states[last].clone();
    state.taken_at = since + SignedDuration::from_secs(90);
    let events = watch.push(state).to_vec();
    assert!(
        events
            .iter()
            .any(|event| event.text.contains("見ていない間に停止")),
        "{events:?}"
    );
    assert!(!events.iter().any(|event| event.text.contains("直前に")));
    assert_eq!(
        step(&watch, "moqt-relay-next のセッションが移動").state,
        StepState::Unknown
    );
    assert_eq!(step(&watch, "moqt-relay に移る").state, StepState::Done);
    // It ended some time in between.
    assert_eq!(watch.finished_at, Some(watch.last.taken_at));
    assert_eq!(watch.finished_since, Some(since));
}

/// The relays that run are Ready, but they are not those of the review.
#[test]
fn the_relays_of_another_change_are_not_counted_for_this_one() {
    let recording = Recording::parse(MOVED).unwrap();
    let mut watch = Watch::new(recording.states[0].clone(), recording.review.as_ref());
    let revision = watch.last.release.revision;
    watch.push(later(&watch, 2, |state| {
        applied(state, revision + 1, "x");
        for pod in &mut state.pods {
            pod.image = "relay:other".into();
        }
    }));
    let ready = step(&watch, "moqt-relay が全台 Ready");
    assert_eq!(ready.state, StepState::Unknown);
    assert!(ready.detail.contains("比べられません"), "{}", ready.detail);
}
