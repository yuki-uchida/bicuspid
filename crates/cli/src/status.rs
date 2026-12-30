use std::{
    collections::BTreeSet,
    io::{Result, Write},
    net::IpAddr,
};

use cutover_core::{
    live::LiveState,
    map::{Map, State},
    object::ObjectId,
    watch::StepState,
};
use jiff::{Timestamp, tz::TimeZone};

pub fn clock(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%H:%M:%S")
        .to_string()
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

fn list(addresses: &[IpAddr]) -> String {
    addresses
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn names(ids: &BTreeSet<ObjectId>) -> String {
    let names: Vec<&str> = ids.iter().map(|id| id.name.as_str()).collect();
    names.join("・")
}

pub fn print(out: &mut impl Write, title: &str, live: &LiveState) -> Result<()> {
    let map = Map::now(live);
    writeln!(out, "{title} の現在（{}）", clock(live.taken_at))?;
    writeln!(out, "  {}", map.summary())?;
    writeln!(
        out,
        "  Helm: revision {}（{}）",
        live.release.revision, live.release.status
    )?;
    for entry in &map.entries {
        let addresses = match entry.addresses.as_slice() {
            [] => String::new(),
            addresses => format!("（{}）", list(addresses)),
        };
        let targets = match entry.targets.len() {
            0 => "動いている先がありません".to_owned(),
            _ => names(&entry.targets),
        };
        writeln!(out, "  入口 {}{addresses} → {targets}", entry.id.name)?;
    }
    for group in &map.groups {
        writeln!(
            out,
            "\n  {}（{}） {} × {} 台",
            group.name(),
            group.role.label(),
            group.tag,
            group.pods.len()
        )?;
        for pod in &group.pods {
            let state = match (&pod.problem, pod.state) {
                (Some(problem), State::Problem) => problem,
                (_, state) => state.label(),
            };
            let old = if pod.is_old { "（前の版）" } else { "" };
            let load = match (&map.measure, pod.load) {
                (Some(measure), Some(count)) if group.is_measured => {
                    format!("  {count} {measure}")
                }
                (Some(measure), None) if group.is_measured => format!("  {measure}の数は不明"),
                _ => String::new(),
            };
            let node = pod.node.as_deref().unwrap_or("ノード未定");
            let addresses = match &pod.addresses {
                Some(addresses) if addresses.is_empty() => "  外部 IP はまだありません".to_owned(),
                Some(addresses) => format!("  外部 IP {}", list(addresses)),
                None => String::new(),
            };
            writeln!(
                out,
                "    {}  {state}{old}{load}  {}  {node}{addresses}",
                pod.name, pod.tag
            )?;
        }
    }
    let counts = live.load.as_ref().and_then(|load| load.counts.reason());
    for reason in live.nodes.reason().into_iter().chain(counts) {
        writeln!(out, "\n  読めなかったもの: {reason}")?;
    }
    Ok(())
}
