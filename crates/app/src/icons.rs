//! Every drawing comes from Lucide (ISC, some of it MIT), whose licence is part
//! of THIRD-PARTY-LICENSES.txt. The clouds' own icons may not be passed on.

use std::borrow::Cow;

use bicuspid_core::{
    assess::Fate,
    map::State,
    scene::{Key, Mark},
    watch::StepKind,
};
use gpui_kit::assets::{Assets, IconName, icon_assets};
use gpui_kit::*;

icon_assets!(
    More,
    [
        Archive,
        ArrowRightLeft,
        BadgeCheck,
        Bot,
        Box,
        Boxes,
        BrickWallShield,
        ChartColumn,
        CircleDashed,
        CirclePlus,
        CircleQuestionMark,
        Clapperboard,
        Cloud,
        CloudCog,
        Container,
        Cuboid,
        Database,
        GitBranch,
        Globe,
        Hourglass,
        KeyRound,
        Layers,
        List,
        LoaderCircle,
        LockKeyhole,
        LogIn,
        LogOut,
        MapPin,
        MapPinned,
        Monitor,
        MousePointerClick,
        Network,
        OctagonAlert,
        Package,
        Pause,
        Play,
        Power,
        PowerOff,
        RefreshCw,
        Rocket,
        RotateCw,
        Router,
        Server,
        ServerOff,
        Settings2,
        ShieldCheck,
        ShipWheel,
        Signpost,
        Table2,
        UserRoundX,
        Users,
        Waypoints
    ]
);

/// The icons of the components and the ones above.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match More.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = Assets.list(path)?;
        all.extend(More.list(path)?);
        all.sort();
        all.dedup();
        Ok(all)
    }
}

/// What a workload does, as far as its name says.
pub fn part(name: &str) -> IconName {
    let is = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if is(&["redis", "cache", "db", "sql", "store", "mongo", "qdrant"]) {
        IconName::Database
    } else if is(&["auth", "token", "vault"]) {
        IconName::ShieldCheck
    } else if is(&["bot", "agent"]) {
        IconName::Bot
    } else if is(&["record", "video", "media"]) {
        IconName::Clapperboard
    } else if is(&["gateway", "proxy", "nginx", "envoy"]) {
        IconName::Router
    } else if is(&["web", "front"]) {
        IconName::Monitor
    } else {
        IconName::Box
    }
}

pub fn key(key: &Key) -> IconName {
    match key {
        Key::Clients => IconName::Users,
        Key::Entry(_) => IconName::Globe,
        Key::Group(id) => part(&id.name),
        Key::Pod(_) => IconName::Container,
        Key::Node(_) => IconName::Server,
        Key::Zone(_) => IconName::MapPin,
    }
}

pub fn mark(mark: Mark) -> IconName {
    match mark {
        Mark::Adds => IconName::Plus,
        Mark::Removes => IconName::Minus,
        Mark::Replaces => IconName::RotateCw,
        Mark::Redirects => IconName::ArrowRightLeft,
        Mark::Changes => IconName::Settings2,
        Mark::Unexplained => IconName::CircleQuestionMark,
    }
}

pub fn state(state: State) -> IconName {
    match state {
        State::Ready | State::Planned(Fate::Keeps) => IconName::CircleCheck,
        State::Planned(Fate::Starts) => IconName::CirclePlus,
        State::Planned(Fate::Stops) => IconName::LogOut,
        State::Planned(Fate::Replaced) => IconName::RotateCw,
        // Which one it hits is open.
        State::Planned(Fate::MayStop) => IconName::CircleQuestionMark,
        State::Starting => IconName::LoaderCircle,
        State::Draining => IconName::LogOut,
        State::Problem => IconName::OctagonAlert,
        State::Missing => IconName::CircleDashed,
    }
}

pub fn step(kind: StepKind) -> IconName {
    match kind {
        StepKind::Apply => IconName::Rocket,
        StepKind::Stranger => IconName::UserRoundX,
        StepKind::Start => IconName::Power,
        StepKind::Leave => IconName::ArrowRightLeft,
        StepKind::Stop => IconName::PowerOff,
        StepKind::Arrive => IconName::Users,
        StepKind::Resource => IconName::Box,
    }
}

/// A resource of Google Cloud, by its Terraform type.
pub fn resource(kind: &str) -> IconName {
    let kind = kind.strip_prefix("google_").unwrap_or(kind);
    let starts = |prefix: &str| kind.starts_with(prefix);
    if kind.contains("_iam_") || starts("service_account") {
        IconName::KeyRound
    } else if starts("secret_manager") {
        IconName::LockKeyhole
    } else if starts("container_node_pool") {
        IconName::Boxes
    } else if starts("container_") || starts("gke_") {
        IconName::ShipWheel
    } else if starts("compute_network") || starts("vpc_access") || starts("service_networking") {
        IconName::Network
    } else if starts("compute_subnetwork") {
        IconName::Waypoints
    } else if starts("compute_firewall") || starts("compute_security") {
        IconName::BrickWallShield
    } else if starts("compute_router") {
        IconName::Router
    } else if starts("compute_address") || starts("compute_global_address") {
        IconName::Globe
    } else if starts("compute_instance") || starts("compute_region_instance") {
        IconName::Monitor
    } else if starts("dns_") {
        IconName::Signpost
    } else if starts("sql_") {
        IconName::Database
    } else if starts("bigquery_table") {
        IconName::Table2
    } else if starts("bigquery_") {
        IconName::ChartColumn
    } else if starts("cloud_run") {
        IconName::CloudCog
    } else if starts("storage_") {
        IconName::Archive
    } else if starts("helm_release") {
        IconName::Package
    } else {
        IconName::Box
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::AssetSource as _;

    use super::Icons;

    /// An icon that is not in the list above would be a blank space, and nobody
    /// would tell.
    #[test]
    fn every_icon_that_is_used_is_there() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut files = vec![std::path::PathBuf::from(folder)];
        let mut seen = 0;
        while let Some(file) = files.pop() {
            if file.is_dir() {
                files.extend(
                    std::fs::read_dir(&file)
                        .unwrap()
                        .map(|one| one.unwrap().path()),
                );
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            for part in text.split("IconName::").skip(1) {
                let end = part.find(|c: char| !c.is_ascii_alphanumeric()).unwrap();
                let mut path = "icons/".to_owned();
                for (index, c) in part[..end].char_indices() {
                    if index > 0 && (c.is_ascii_uppercase() || c.is_ascii_digit()) {
                        path.push('-');
                    }
                    path.push(c.to_ascii_lowercase());
                }
                if part.starts_with(|c: char| c.is_ascii_uppercase()) {
                    seen += 1;
                    let icon = Icons.load(&format!("{path}.svg")).unwrap();
                    assert!(icon.is_some(), "{}: {path}", file.display());
                }
            }
        }
        assert!(seen > 50, "{seen}");
    }
}
