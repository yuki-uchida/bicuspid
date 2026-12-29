//! What runs in the cluster at one moment.

use std::{collections::BTreeMap, net::IpAddr};

use anyhow::{Context, Result};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{object::ManifestSet, relay::RelayGroup};

/// Something Cutover asked for. What it could not read stays visible as such:
/// a rule must handle `Unavailable`, and may never read it as "fine".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fetched<T> {
    Known(T),
    /// Why it is missing, for the operator.
    Unavailable(String),
}

impl<T> Fetched<T> {
    pub fn known(&self) -> Option<&T> {
        match self {
            Self::Known(value) => Some(value),
            Self::Unavailable(_) => None,
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Known(_) => None,
            Self::Unavailable(reason) => Some(reason),
        }
    }

    pub fn from_result(result: Result<T>) -> Self {
        match result {
            Ok(value) => Self::Known(value),
            Err(error) => Self::Unavailable(format!("{error:#}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveState {
    pub taken_at: Timestamp,
    pub release: Release,
    /// The workloads and Services as the cluster has them now.
    pub objects: ManifestSet,
    pub pods: Vec<Pod>,
    pub nodes: Fetched<Vec<Node>>,
    /// Client sessions by relay, that is, by Pod name.
    pub sessions: Fetched<BTreeMap<String, RelayPresence>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    /// 0 when the release is not installed.
    pub revision: u64,
    pub status: String,
    #[serde(default)]
    pub updated: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// `ManifestSet::fingerprint` of what Helm applied.
    #[serde(default)]
    pub content: Option<String>,
}

impl Release {
    pub fn not_installed() -> Self {
        Self {
            revision: 0,
            status: "not-installed".to_owned(),
            updated: None,
            description: None,
            content: None,
        }
    }

    pub fn parse_status(text: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(text).context("helm status の出力を読めません")?;
        let info = &value["info"];
        Ok(Self {
            revision: value["version"]
                .as_u64()
                .context("helm status に version がありません")?,
            status: info["status"].as_str().unwrap_or("unknown").to_owned(),
            updated: info["last_deployed"].as_str().map(str::to_owned),
            description: info["description"].as_str().map(str::to_owned),
            content: value["manifest"]
                .as_str()
                .map(|manifest| {
                    Ok::<_, anyhow::Error>(ManifestSet::parse_yaml(manifest)?.fingerprint())
                })
                .transpose()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pod {
    pub name: String,
    pub component: Option<String>,
    pub relay_group: Option<String>,
    pub node: Option<String>,
    pub ready: bool,
    pub terminating: bool,
    pub image: String,
    pub restarts: u64,
    /// Why the Pod does not run, in the cluster's own words.
    pub problem: Option<String>,
    /// Changes when a StatefulSet replaces a Pod under the same name.
    pub uid: String,
    pub finished: bool,
    #[serde(default)]
    pub created_at: Option<Timestamp>,
    /// Since when it is Ready.
    #[serde(default)]
    pub ready_at: Option<Timestamp>,
    /// When somebody asked it to stop.
    #[serde(default)]
    pub stopping_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub pool: Option<String>,
    pub zone: Option<String>,
    pub ready: bool,
    /// Not cordoned, and without a taint that keeps ordinary Pods away.
    pub schedulable: bool,
    pub labels: BTreeMap<String, String>,
    /// All that Pods can ask of it, whoever uses it now.
    #[serde(default)]
    pub allocatable: Option<Resources>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resources {
    pub cpu_millis: u64,
    pub memory: u64,
}

impl Resources {
    /// `cpu` and `memory` as Kubernetes writes them, such as `500m` and `2Gi`.
    pub fn parse(value: &Value) -> Self {
        let read = |name: &str| match &value[name] {
            Value::String(text) => quantity(text),
            Value::Number(number) => number.as_f64(),
            _ => None,
        };
        Self {
            cpu_millis: (read("cpu").unwrap_or_default() * 1000.0) as u64,
            memory: read("memory").unwrap_or_default() as u64,
        }
    }

    pub fn holds(&self, other: &Self) -> bool {
        self.cpu_millis >= other.cpu_millis && self.memory >= other.memory
    }
}

impl std::fmt::Display for Resources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "CPU {}m・メモリ {} MiB",
            self.cpu_millis,
            self.memory.div_ceil(1 << 20)
        )
    }
}

fn quantity(text: &str) -> Option<f64> {
    let digits = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let factor = match unit {
        "" => 1.0,
        "m" => 0.001,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "Ki" => 1024.0,
        "Mi" => 1_048_576.0,
        "Gi" => 1_073_741_824.0,
        "Ti" => 1_099_511_627_776.0,
        _ => return None,
    };
    Some(number.parse::<f64>().ok()? * factor)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayPresence {
    pub client_sessions: u64,
    pub draining: bool,
    pub public_host: String,
    /// When the relay last wrote this; it does so every 5 s.
    pub updated_at_ms: i64,
}

/// What a relay's public name answers, seen from this machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    pub addresses: Vec<IpAddr>,
    /// `Ok` when the certificate is trusted and names the host.
    pub tls: Fetched<()>,
}

fn text(value: &Value, pointer: &str) -> Option<String> {
    value.pointer(pointer)?.as_str().map(str::to_owned)
}

fn time(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

fn condition<'a>(value: &'a Value, kind: &str) -> Option<&'a Value> {
    value["status"]["conditions"]
        .as_array()?
        .iter()
        .find(|condition| condition["type"] == kind)
}

fn is_true(condition: Option<&Value>) -> bool {
    condition.is_some_and(|condition| condition["status"] == "True")
}

/// What the usual problems of a Pod mean. The cluster's own words are long, so
/// they stay with the Pod.
pub fn in_short(problem: &str) -> String {
    let reason = problem.split(':').next().unwrap_or_default();
    let meaning = match reason {
        "ErrImagePull" | "ImagePullBackOff" | "InvalidImageName" => "イメージを取得できません",
        "CrashLoopBackOff" => "起動してもすぐに終了し、再起動を繰り返しています",
        "CreateContainerConfigError" => "Secret か ConfigMap が足りず、起動できません",
        "CreateContainerError" | "RunContainerError" => "コンテナを起動できません",
        _ if problem.contains("nodes are available") => "置けるノードがありません",
        _ => {
            let mut text: String = problem.chars().take(80).collect();
            if text.len() < problem.len() {
                text.push('…');
            }
            return text;
        }
    };
    meaning.to_owned()
}

impl Pod {
    /// Waits for something it never got, so none of its containers has run.
    pub fn is_stuck(&self) -> bool {
        !self.ready && self.restarts == 0 && self.problem.is_some() && !self.finished
    }

    pub fn all(objects: &ManifestSet) -> Vec<Self> {
        objects
            .of_kind("Pod")
            .map(|(name, value)| Self::parse(name, value))
            .collect()
    }

    fn parse(name: &str, value: &Value) -> Self {
        let phase = value["status"]["phase"].as_str().unwrap_or_default();
        let containers = value["status"]["containerStatuses"].as_array();
        let waiting = containers.into_iter().flatten().find_map(|container| {
            let waiting = container.pointer("/state/waiting")?;
            let reason = waiting["reason"].as_str()?;
            // The normal way to a running container is not a problem.
            if matches!(reason, "ContainerCreating" | "PodInitializing") {
                return None;
            }
            Some(match waiting["message"].as_str() {
                Some(message) => format!("{reason}: {message}"),
                None => reason.to_owned(),
            })
        });
        let unscheduled = condition(value, "PodScheduled")
            .filter(|condition| condition["status"] == "False")
            .and_then(|condition| condition["message"].as_str())
            .map(str::to_owned);
        let failed = (phase == "Failed").then(|| {
            text(value, "/status/message")
                .or_else(|| text(value, "/status/reason"))
                .unwrap_or_else(|| "Failed".to_owned())
        });
        Self {
            name: name.to_owned(),
            component: text(value, "/metadata/labels/app.kubernetes.io~1name"),
            relay_group: text(value, "/metadata/labels/moq-wasm.io~1relay-group"),
            node: text(value, "/spec/nodeName"),
            ready: is_true(condition(value, "Ready")),
            terminating: value["metadata"]["deletionTimestamp"].is_string(),
            image: text(value, "/spec/containers/0/image").unwrap_or_default(),
            restarts: containers
                .into_iter()
                .flatten()
                .filter_map(|container| container["restartCount"].as_u64())
                .sum(),
            problem: waiting.or(unscheduled).or(failed),
            uid: text(value, "/metadata/uid").unwrap_or_default(),
            finished: matches!(phase, "Succeeded" | "Failed"),
            created_at: time(&value["metadata"]["creationTimestamp"]),
            ready_at: condition(value, "Ready")
                .filter(|ready| ready["status"] == "True")
                .and_then(|ready| time(&ready["lastTransitionTime"])),
            // Kubernetes writes down when it will be killed.
            stopping_at: time(&value["metadata"]["deletionTimestamp"]).map(|end| {
                let grace = value["metadata"]["deletionGracePeriodSeconds"].as_i64();
                end - SignedDuration::from_secs(grace.unwrap_or(0))
            }),
        }
    }
}

impl Node {
    pub fn parse_list(text: &str) -> Result<Vec<Self>> {
        let list: Value =
            serde_json::from_str(text).context("kubectl get nodes の出力を読めません")?;
        let items = list["items"]
            .as_array()
            .context("kubectl get nodes に items がありません")?;
        Ok(items.iter().map(Self::parse).collect())
    }

    fn parse(value: &Value) -> Self {
        let labels: BTreeMap<String, String> = value["metadata"]["labels"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect();
        let repelled = value["spec"]["taints"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|taint| taint["effect"] == "NoSchedule" || taint["effect"] == "NoExecute");
        Self {
            name: text(value, "/metadata/name").unwrap_or_default(),
            pool: labels.get("cloud.google.com/gke-nodepool").cloned(),
            zone: labels.get("topology.kubernetes.io/zone").cloned(),
            ready: is_true(condition(value, "Ready")),
            schedulable: value["spec"]["unschedulable"] != true && !repelled,
            labels,
            allocatable: value.pointer("/status/allocatable").map(Resources::parse),
        }
    }

    /// Whether a relay of `group` can run here once the node is free.
    pub fn accepts(&self, group: &RelayGroup) -> bool {
        self.takes(&group.node_selector, &group.requests)
    }

    /// Whether a Pod that asks for this can run here once the node is free.
    pub(crate) fn takes(&self, labels: &BTreeMap<String, String>, requests: &Resources) -> bool {
        self.ready
            && self.schedulable
            && self
                .allocatable
                .is_none_or(|allocatable| allocatable.holds(requests))
            && labels
                .iter()
                .all(|(key, value)| self.labels.get(key) == Some(value))
    }
}

/// Parses what the read-only Redis script in `collect` prints: one JSON object
/// per relay, or an empty table.
pub fn parse_presence(output: &str) -> Result<BTreeMap<String, RelayPresence>> {
    let value: Value = serde_json::from_str(output.trim()).context("Redis の応答を読めません")?;
    // Lua's cjson prints an empty table as `{}`.
    let Some(relays) = value.as_array() else {
        return Ok(BTreeMap::new());
    };
    relays
        .iter()
        .map(|relay| {
            let field = |name: &str| relay[name].as_str().unwrap_or_default();
            let id = field("relay_id");
            anyhow::ensure!(!id.is_empty(), "relay_id のない登録があります");
            Ok((
                id.to_owned(),
                RelayPresence {
                    client_sessions: field("client_sessions")
                        .parse()
                        .with_context(|| format!("{id} の client_sessions を読めません"))?,
                    draining: field("status") == "draining",
                    public_host: field("public_host").to_owned(),
                    updated_at_ms: field("updated_at").parse().unwrap_or_default(),
                },
            ))
        })
        .collect()
}

impl LiveState {
    /// Relay Pods of a group that exist now, finished ones left out.
    pub fn relay_pods<'a>(&'a self, group: &'a str) -> impl Iterator<Item = &'a Pod> {
        self.pods.iter().filter(move |pod| {
            pod.component.as_deref() == Some("relay")
                && pod.relay_group.as_deref().unwrap_or("main") == group
                && !pod.finished
        })
    }

    /// The client sessions of a relay, or `None` when nobody can tell.
    pub fn sessions_of(&self, pod: &Pod) -> Option<u64> {
        // What an earlier Pod with its name wrote stays there for a while.
        let own = |presence: &&RelayPresence| {
            presence.updated_at_ms == 0
                || pod
                    .created_at
                    .is_none_or(|created| presence.updated_at_ms >= created.as_millisecond())
        };
        match self.sessions.known()?.get(&pod.name).filter(own) {
            Some(presence) => Some(presence.client_sessions),
            // A relay registers when it starts, so this one has yet to.
            None if !pod.ready && !pod.terminating && pod.restarts == 0 => Some(0),
            None => None,
        }
    }

    /// The sessions of a group, or `None` when any of its relays is unknown.
    pub fn group_sessions(&self, group: &str) -> Option<u64> {
        self.sessions.known()?;
        self.relay_pods(group)
            .map(|pod| self.sessions_of(pod))
            .sum()
    }

    /// The addresses of the Service a relay has for itself, which has the name
    /// of its Pod. `None` when that is no load balancer.
    pub fn own_addresses(&self, relay: &str) -> Option<Vec<IpAddr>> {
        let service = self.objects.get("Service", relay)?;
        (service["spec"]["type"] == "LoadBalancer").then(|| self.load_balancer_ips(relay))
    }

    /// The external addresses of a Service.
    pub fn load_balancer_ips(&self, service: &str) -> Vec<IpAddr> {
        self.objects
            .get("Service", service)
            .and_then(|service| service["status"]["loadBalancer"]["ingress"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|ingress| ingress["ip"].as_str()?.parse().ok())
            .collect()
    }
}
