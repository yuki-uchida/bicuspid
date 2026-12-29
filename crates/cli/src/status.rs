use std::{
    io::{Result, Write},
    net::IpAddr,
};

use cutover_core::{
    live::LiveState,
    map::{self, Map, State},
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

pub fn print(out: &mut impl Write, title: &str, live: &LiveState) -> Result<()> {
    let map = Map::now(live);
    writeln!(out, "{title} の現在（{}）", clock(live.taken_at))?;
    writeln!(out, "  {}", map.summary())?;
    writeln!(
        out,
        "  Helm: revision {}（{}）",
        live.release.revision, live.release.status
    )?;
    match &map.shared {
        Some(shared) => {
            writeln!(
                out,
                "  共有アドレス {}{} → {}",
                shared.service,
                if shared.addresses.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", list(&shared.addresses))
                },
                shared.target.as_deref().unwrap_or("全グループ")
            )?;
        }
        None => writeln!(out, "  共有アドレスなし（各リレーへ直接接続）")?,
    }
    for group in &map.groups {
        writeln!(
            out,
            "\n  {}（{}） {} × {} 台",
            group.name,
            group.role.label(),
            group.tag,
            group.relays.len()
        )?;
        for relay in &group.relays {
            let state = match (&relay.problem, relay.state) {
                (Some(problem), State::Problem) => problem,
                (_, state) => state.label(),
            };
            let sessions = relay.sessions.map_or_else(
                || "セッション数不明".to_owned(),
                |count| format!("{count} セッション"),
            );
            let node = relay.node.as_deref().unwrap_or("ノード未定");
            let addresses = match &relay.addresses {
                Some(addresses) if addresses.is_empty() => "  外部 IP はまだありません".to_owned(),
                Some(addresses) => format!("  外部 IP {}", list(addresses)),
                None => String::new(),
            };
            writeln!(
                out,
                "    {}  {state}  {sessions}  {}  {node}{addresses}",
                relay.name, relay.tag
            )?;
        }
    }
    let services = map::services(live);
    if !services.is_empty() {
        writeln!(out, "\n  ほかのサービス")?;
        for service in services {
            let problem = service
                .problem
                .map_or_else(String::new, |problem| format!("  {problem}"));
            writeln!(
                out,
                "    {}  {} / {} 台が Ready  {}{problem}",
                service.name, service.ready, service.wanted, service.tag
            )?;
        }
    }
    for reason in [live.nodes.reason(), live.sessions.reason()]
        .into_iter()
        .flatten()
    {
        writeln!(out, "\n  読めなかったもの: {reason}")?;
    }
    Ok(())
}
