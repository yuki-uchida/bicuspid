//! Two real cutovers on a five-node cluster with real relays and 21 clients,
//! recorded with `cutover watch --save`. In `moved` the clients reached the
//! relays directly and got the GOAWAY; in `cut-off` they came through the shared
//! address, which stopped forwarding before the GOAWAY arrived.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use cutover_core::{
    live::Fetched,
    recording::Recording,
    watch::{Step, StepState, Watch},
};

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
    watch.steps().into_iter().find(|step| step.title.contains(title)).unwrap()
}

#[test]
fn clients_that_moved_are_told_from_clients_that_were_cut_off() {
    let moved = play(Recording::parse(MOVED).unwrap());
    assert!(moved.is_finished());
    assert_eq!(step(&moved, "main に接続").state, StepState::Done);
    // One of the 21 stayed until the timeout; the other relay stopped early.
    let left = step(&moved, "next のクライアントが移動");
    assert_eq!(left.state, StepState::DoneBadly);
    assert!(left.detail.contains("直前に 1 セッション"), "{}", left.detail);
    assert!(moved.events.iter().any(|event| event.text == "moqt-relay-next-1 が停止（セッションはすべて移動済み）"));

    let cut_off = play(Recording::parse(CUT_OFF).unwrap());
    assert!(step(&cut_off, "main のクライアントが移動").detail.contains("直前に 21 セッション"));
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
    assert_eq!(step(&watch, "main のクライアントが移動").state, StepState::Unknown);
    assert_eq!(step(&watch, "next に接続").state, StepState::Unknown);
    assert!(watch.is_finished());
}

#[test]
fn a_recording_that_was_cut_short_still_opens() {
    let short = &MOVED[..MOVED.len() - 40];
    assert_eq!(Recording::parse(short).unwrap().states.len() + 1, Recording::parse(MOVED).unwrap().states.len());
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
