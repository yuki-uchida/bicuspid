//! Writes down what this version makes of the recordings, for the version in
//! Blood to be compared with: `cargo test -p bicuspid-app golden -- --ignored`

use core::prelude::v1::test;
use std::{fmt::Write as _, fs, path::Path};

use bicuspid_core::{live::Fetched, recording::Recording, scene::Key, scene::Scene};

use super::flow;

/// Widths and heights, from a large window to one with hardly any room.
const SIZES: [(f32, f32); 5] = [
    (1306., 860.),
    (1060., 560.),
    (1306., 420.),
    (760., 500.),
    (420., 200.),
];

fn name(key: &Key) -> String {
    match key {
        Key::Clients => "clients".to_owned(),
        Key::Entry(id) => format!("entry {id}"),
        Key::Group(id) => format!("group {id}"),
        Key::Pod(name) => format!("pod {name}"),
        Key::Node(name) => format!("node {name}"),
        Key::Zone(name) => format!("zone {name}"),
    }
}

fn list<T: ToString>(items: impl IntoIterator<Item = T>) -> String {
    let items: Vec<String> = items.into_iter().map(|item| item.to_string()).collect();
    items.join(",")
}

fn or<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| value.to_string())
}

fn told(scene: &Scene) -> Result<String, std::fmt::Error> {
    let mut out = String::new();
    let map = &scene.map;
    writeln!(out, "summary {}", map.summary())?;
    writeln!(out, "measure {} {}", or(map.measure.clone()), map.is_rate)?;
    writeln!(out, "total {}", or(map.total_load()))?;
    for id in &scene.front {
        writeln!(out, "front {id}")?;
    }
    for entry in &map.entries {
        writeln!(
            out,
            "entry {} outside={} ports={} hosts={} addresses={} targets={}",
            entry.id,
            entry.is_outside,
            list(&entry.ports),
            list(&entry.hosts),
            list(&entry.addresses),
            list(&entry.targets),
        )?;
    }
    for group in &map.groups {
        writeln!(
            out,
            "group {} {:?} tag={} measured={} load={}",
            group.id,
            group.role,
            group.tag,
            group.is_measured,
            or(group.load)
        )?;
        for pod in &group.pods {
            writeln!(
                out,
                "  {} [{}] {:?} old={} tag={} node={} addresses={} load={} restarts={} problem={}",
                pod.name,
                pod.short,
                pod.state,
                pod.is_old,
                pod.tag,
                or(pod.node.clone()),
                or(pod.addresses.as_ref().map(list)),
                or(pod.load),
                pod.restarts,
                or(pod.problem.clone()),
            )?;
        }
    }
    for (from, to) in &scene.links {
        writeln!(out, "link {} -> {}", name(from), name(to))?;
    }
    match &scene.nodes {
        Fetched::Unavailable(reason) => writeln!(out, "nodes unknown: {reason}")?,
        Fetched::Known(nodes) => {
            for node in nodes {
                writeln!(
                    out,
                    "node {} pool={} zone={} ready={} schedulable={} free={} pods={}",
                    node.node,
                    or(node.pool.clone()),
                    or(node.zone.clone()),
                    node.ready,
                    node.schedulable,
                    node.free,
                    list(node.pods.iter().map(|(pod, id)| format!("{pod}@{id}"))),
                )?;
            }
        }
    }
    for (width, room) in SIZES {
        let frame = flow::arrange(scene, width, room, 0);
        writeln!(
            out,
            "layout {width}x{room} fit={} height={} tiles={}",
            frame.fit,
            tenths(frame.height),
            list(&frame.tiles)
        )?;
        for (key, rect) in &frame.boxes {
            let at = [rect.x, rect.y, rect.w, rect.h].map(tenths);
            writeln!(out, "  {} {}", name(key), list(at))?;
        }
    }
    Ok(out)
}

fn tenths(value: f32) -> i64 {
    (value * 10.).round() as i64
}

#[test]
#[ignore = "writes files"]
fn golden() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in fs::read_dir(root.join("crates/core/tests/recordings"))? {
        let file = file?.path();
        let recording = Recording::parse(&fs::read_to_string(&file)?)?;
        let mut out = String::new();
        let review = recording.review.iter();
        let first = review.filter_map(|review| review.live.known());
        for (index, live) in first.chain(&recording.states).enumerate() {
            write!(out, "look {index}\n{}", told(&Scene::now(live))?)?;
        }
        let name = file.with_extension("txt");
        let name = name.file_name().unwrap_or_default();
        fs::write(root.join("blood/golden").join(name), out)?;
    }
    Ok(())
}
