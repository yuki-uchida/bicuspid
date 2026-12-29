//! Which step of a blue/green update a change is.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::relay::Topology;

/// The one thing a change does to the relays that matters most to clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Phase {
    /// No release yet.
    Install,
    /// Step 1: new relays start, and clients do not reach them yet.
    Prepare { groups: Vec<String> },
    /// Step 2: new clients go to `to`, and the relays of `from` send theirs over.
    Cutover { from: Vec<String>, to: Vec<String> },
    /// The shared address moves, but the old relays keep running.
    SwitchOnly { from: Vec<String>, to: Vec<String> },
    /// No relay is left behind the address clients use.
    Outage { from: Vec<String> },
    /// New relays start and take clients at once.
    ExpandServing { groups: Vec<String> },
    /// Some of the serving groups stop.
    ShrinkServing { groups: Vec<String> },
    /// The relays in production restart one after another.
    RestartServing { groups: Vec<String> },
    /// The number of relays in production changes.
    Scale { groups: Vec<String> },
    /// Only relays without clients of the shared address change.
    Standby { groups: Vec<String> },
    /// The relays stay as they are.
    Untouched,
}

fn names(groups: &BTreeSet<&str>) -> Vec<String> {
    groups.iter().map(|name| (*name).to_owned()).collect()
}

impl Phase {
    pub fn classify(before: &Topology, after: &Topology) -> Self {
        let running = |topology: &Topology| -> BTreeSet<String> {
            topology.running().map(|group| group.name.clone()).collect()
        };
        let (ran, runs) = (running(before), running(after));
        if ran.is_empty() {
            return if runs.is_empty() {
                Self::Untouched
            } else {
                Self::Install
            };
        }
        let (served, serves) = (before.serving(), after.serving());
        if !served.is_empty() && serves.is_empty() {
            return Self::Outage {
                from: names(&served),
            };
        }
        let started: BTreeSet<&str> = runs.difference(&ran).map(String::as_str).collect();
        let stopped: BTreeSet<&str> = ran.difference(&runs).map(String::as_str).collect();
        // The clients move when none of the old serving groups serves any more.
        if !served.is_empty() && served.is_disjoint(&serves) {
            let (from, to) = (names(&served), names(&serves));
            return if served.is_subset(&stopped) {
                Self::Cutover { from, to }
            } else {
                Self::SwitchOnly { from, to }
            };
        }
        let stopped_serving: BTreeSet<&str> = stopped.intersection(&served).copied().collect();
        if !stopped_serving.is_empty() {
            return Self::ShrinkServing {
                groups: names(&stopped_serving),
            };
        }
        let kept = |changed: &dyn Fn(&str) -> bool, among: &BTreeSet<&str>| -> BTreeSet<String> {
            ran.intersection(&runs)
                .filter(|name| among.contains(name.as_str()) && changed(name))
                .cloned()
                .collect()
        };
        let restarted = kept(
            &|name| before.groups[name].template != after.groups[name].template,
            &serves,
        );
        if !restarted.is_empty() {
            return Self::RestartServing {
                groups: restarted.into_iter().collect(),
            };
        }
        let started_serving: BTreeSet<&str> = started.intersection(&serves).copied().collect();
        if !started_serving.is_empty() {
            return Self::ExpandServing {
                groups: names(&started_serving),
            };
        }
        if !started.is_empty() {
            return Self::Prepare {
                groups: names(&started),
            };
        }
        let scaled = kept(
            &|name| before.groups[name].replicas != after.groups[name].replicas,
            &serves,
        );
        if !scaled.is_empty() {
            return Self::Scale {
                groups: scaled.into_iter().collect(),
            };
        }
        let standby: Vec<String> = before
            .groups
            .keys()
            .chain(after.groups.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|name| before.groups.get(*name) != after.groups.get(*name))
            .cloned()
            .collect();
        if standby.is_empty() {
            Self::Untouched
        } else {
            Self::Standby { groups: standby }
        }
    }

    pub fn title(&self) -> String {
        let list = |groups: &[String]| groups.join("・");
        match self {
            Self::Install => "新規インストール".to_owned(),
            Self::Prepare { groups } => format!("手順 1/2  新しいリレー {} を用意", list(groups)),
            Self::Cutover { from, to } => {
                format!("手順 2/2  {} から {} へ切り替え", list(from), list(to))
            }
            Self::SwitchOnly { from, to } => {
                format!("共有アドレスだけを {} から {} へ変更", list(from), list(to))
            }
            Self::Outage { from } => format!("{} が止まり、接続先がなくなる", list(from)),
            Self::ExpandServing { groups } => format!("{} を現用に追加", list(groups)),
            Self::ShrinkServing { groups } => format!("{} を現用から外す", list(groups)),
            Self::RestartServing { groups } => format!("現用の {} を順に再起動", list(groups)),
            Self::Scale { groups } => format!("現用の {} の台数を変更", list(groups)),
            Self::Standby { groups } => format!("待機側の {} だけを変更", list(groups)),
            Self::Untouched => "リレーは変わらない".to_owned(),
        }
    }

    /// What clients notice.
    pub fn summary(&self) -> &'static str {
        match self {
            Self::Install => "まだクライアントはいません。",
            Self::Prepare { .. } => "現用のリレーと接続中のクライアントには触れません。",
            Self::Cutover { .. } => {
                "旧リレーが GOAWAY を送り、接続中のクライアントを新リレーへ移します。"
            }
            Self::SwitchOnly { .. } => {
                "旧リレーが GOAWAY を送らないため、接続中のクライアントが取り残されます。"
            }
            Self::Outage { .. } => "新しいクライアントが接続できなくなります。",
            Self::ExpandServing { .. } => "新しいリレーは起動するとすぐ接続を受けます。",
            Self::ShrinkServing { .. } => "止まるリレーのクライアントは、残るリレーへ移ります。",
            Self::RestartServing { .. } => {
                "1台ずつ止まり、そのたびに接続中のクライアントがほかのリレーへ移ります。"
            }
            Self::Scale { .. } => {
                "減らす場合、止まるリレーのクライアントはほかのリレーへ移ります。"
            }
            Self::Standby { .. } => "共有アドレスのクライアントには影響しません。",
            Self::Untouched => "接続中のクライアントに影響する変更はありません。",
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            Self::Install => "全リレーの起動を待ち、DNS を各リレーの外部 IP に向けます。",
            Self::Prepare { .. } => {
                "新リレーが全台 Ready になり、公開名の DNS と証明書が通ったら、手順 2/2 の values を確認します。"
            }
            Self::Cutover { .. } => {
                "適用したら「ライブ」で、旧リレーのセッションが 0 になるまで見届けます。"
            }
            Self::SwitchOnly { .. } | Self::Outage { .. } => {
                "このまま適用せず、values を直します。"
            }
            Self::ExpandServing { .. }
            | Self::ShrinkServing { .. }
            | Self::RestartServing { .. }
            | Self::Scale { .. } => {
                "適用したら「ライブ」で、セッションの移動と Ready を見届けます。"
            }
            Self::Standby { .. } => {
                "適用したら「ライブ」で、待機側のリレーが確認したとおりになったことを見ます。"
            }
            Self::Untouched => "適用したら「ライブ」で Ready を確認します。",
        }
    }

    /// How to return once the change is applied. Nothing where it must not be
    /// applied in the first place.
    pub fn way_back(&self) -> Option<&'static str> {
        match self {
            Self::SwitchOnly { .. } | Self::Outage { .. } | Self::Untouched => None,
            Self::Install => Some("DNS を向ける前なら、helm uninstall してやり直せます。"),
            Self::Prepare { .. } | Self::Standby { .. } => {
                Some("前の values を確認して適用すれば戻ります。現用のリレーには触れません。")
            }
            // `helm rollback` points the shared address at relays that have yet
            // to start. On a real cluster it had no ready relay meanwhile.
            Self::Cutover { .. } => Some(
                "helm rollback は使いません。止めたリレーが起動し終わるまで、共有アドレスの先が空になります。前のイメージを手順 1/2 で起動し直してから、手順 2/2 で切り替えます。",
            ),
            Self::ExpandServing { .. }
            | Self::ShrinkServing { .. }
            | Self::RestartServing { .. }
            | Self::Scale { .. } => Some(
                "前の values を確認して適用すれば戻りますが、そのときもリレーが止まり、クライアントがもう一度移ります。",
            ),
        }
    }

    /// Whether running relays with clients stop.
    pub fn moves_clients(&self) -> bool {
        matches!(
            self,
            Self::Cutover { .. }
                | Self::SwitchOnly { .. }
                | Self::Outage { .. }
                | Self::ShrinkServing { .. }
                | Self::RestartServing { .. }
                | Self::Scale { .. }
        )
    }
}
