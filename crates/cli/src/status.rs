use std::io::{Result, Write};

use cutover_core::{
    live::{Fetched, LiveState},
    relay::{Topology, image_tag},
    watch::StepState,
};
use jiff::{Timestamp, tz::TimeZone};

pub fn clock(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system()).strftime("%H:%M:%S").to_string()
}

pub fn mark(state: StepState) -> &'static str {
    match state {
        StepState::Waiting => "・",
        StepState::Doing => "▶",
        StepState::Done => "✓",
        StepState::DoneBadly => "!",
        StepState::Unknown => "?",
        StepState::Problem => "✗",
    }
}

pub fn print(out: &mut impl Write, title: &str, live: &LiveState) -> Result<()> {
    let topology = Topology::from_manifests(&live.objects);
    writeln!(out, "{title} の現在（{}）", clock(live.taken_at))?;
    writeln!(out, "  Helm: revision {}（{}）", live.release.revision, live.release.status)?;
    match &topology.shared {
        Some(shared) => writeln!(
            out,
            "  共有アドレス {} → {}",
            shared.service,
            shared.group.as_deref().unwrap_or("全グループ")
        )?,
        None => writeln!(out, "  共有アドレスなし（各リレーへ直接接続）")?,
    }
    let serving = topology.serving();
    for group in topology.groups.values() {
        let role = match (group.replicas, serving.contains(group.name.as_str())) {
            (0, _) => "停止中",
            (_, true) => "本番",
            (_, false) => "待機",
        };
        writeln!(out, "\n  {}（{role}） {} × {} 台", group.name, group.tag(), group.replicas)?;
        for pod in live.relay_pods(&group.name) {
            let state = match (pod.terminating, pod.ready, &pod.problem) {
                (true, ..) => "停止中".to_owned(),
                (_, true, _) => "Ready".to_owned(),
                (_, _, Some(problem)) => problem.clone(),
                _ => "起動中".to_owned(),
            };
            let sessions = live
                .sessions_of(&pod.name)
                .map_or_else(|| "セッション数不明".to_owned(), |count| format!("{count} セッション"));
            writeln!(
                out,
                "    {}  {state}  {sessions}  {}  {}",
                pod.name,
                image_tag(&pod.image),
                pod.node.as_deref().unwrap_or("ノード未定")
            )?;
        }
    }
    let others: Vec<_> = live
        .pods
        .iter()
        .filter(|pod| pod.component.as_deref() != Some("relay") && !pod.finished)
        .collect();
    if !others.is_empty() {
        writeln!(out, "\n  ほかのサービス")?;
        for pod in others {
            writeln!(
                out,
                "    {}  {}",
                pod.name,
                match (&pod.problem, pod.ready) {
                    (Some(problem), _) => problem,
                    (None, true) => "Ready",
                    (None, false) => "起動中",
                }
            )?;
        }
    }
    for reason in [live.nodes.reason(), Fetched::reason(&live.sessions)].into_iter().flatten() {
        writeln!(out, "\n  読めなかったもの: {reason}")?;
    }
    Ok(())
}
