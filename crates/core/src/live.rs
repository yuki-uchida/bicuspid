//! What runs in the cluster at one moment.

use std::{collections::BTreeMap, net::IpAddr};

use anyhow::{Context, Result};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    object::{ManifestSet, ObjectId},
    topology::Workload,
};

/// Something Bicuspid asked for. What it could not read stays visible as such:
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
    /// `None` when the team has not said what to count.
    #[serde(default)]
    pub load: Option<Load>,
}

/// How much each Pod carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Load {
    /// What is counted, such as 接続.
    pub name: String,
    /// It passes, so a Pod that stops leaves none of it behind.
    #[serde(default)]
    pub is_rate: bool,
    /// By Pod name.
    pub counts: Fetched<BTreeMap<String, Count>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Count {
    pub value: u64,
    /// The Pod says that it is sending its clients away.
    #[serde(default)]
    pub leaving: bool,
    /// When the Pod itself wrote this down. `None` when somebody measured it.
    #[serde(default)]
    pub written_at: Option<Timestamp>,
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
    /// What made it. `None` for the Pod of a Job, and for one on its own.
    pub workload: Option<ObjectId>,
    /// Made from the template the workload has now. `None` when nothing tells.
    #[serde(default)]
    pub is_current: Option<bool>,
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

/// What a public name answers, seen from this machine.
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

    pub(crate) fn serves(&self) -> bool {
        self.ready && !self.terminating
    }

    /// The Pods of these workloads.
    pub fn of(workloads: &ManifestSet, pods: &ManifestSet) -> Vec<Self> {
        pods.of_kind("Pod")
            .filter_map(|(name, value)| {
                let id = owner(value)?;
                let workload = workloads.get(&id.kind, &id.name)?;
                Some(Self {
                    is_current: is_current(&id, workload, value),
                    workload: Some(id),
                    ..Self::parse(name, value)
                })
            })
            .collect()
    }

    /// Whether it runs what its workload asks for now.
    pub fn is_up_to_date(&self, workload: &Workload) -> bool {
        self.is_current.unwrap_or(self.image == workload.image)
    }

    pub(crate) fn parse(name: &str, value: &Value) -> Self {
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
            workload: None,
            is_current: None,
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

/// The Deployment, StatefulSet or DaemonSet a Pod belongs to.
fn owner(pod: &Value) -> Option<ObjectId> {
    let owner = &pod["metadata"]["ownerReferences"][0];
    let (kind, name) = (owner["kind"].as_str()?, owner["name"].as_str()?);
    if kind != "ReplicaSet" {
        return Some(ObjectId::new(kind, name));
    }
    let hash = pod["metadata"]["labels"]["pod-template-hash"].as_str()?;
    let deployment = name.strip_suffix(hash)?.strip_suffix('-')?;
    Some(ObjectId::new("Deployment", deployment))
}

/// ponytail: a DaemonSet does not say which revision is the newest, so its
/// Pods are told apart by their image. Its ControllerRevisions would tell.
fn is_current(id: &ObjectId, workload: &Value, pod: &Value) -> Option<bool> {
    let status = &workload["status"];
    // Until the controller has seen a new template, every Pod is of an old one.
    if status["observedGeneration"].as_u64()? < workload["metadata"]["generation"].as_u64()? {
        return Some(false);
    }
    match id.kind.as_str() {
        "StatefulSet" => Some(
            pod["metadata"]["labels"]["controller-revision-hash"].as_str()?
                == status["updateRevision"].as_str()?,
        ),
        "Deployment" => {
            // It names its new ReplicaSet in quotes, whatever it says about it.
            let progress = condition(workload, "Progressing")?["message"].as_str()?;
            let newest = progress.split('"').nth(1)?;
            Some(newest == pod["metadata"]["ownerReferences"][0]["name"].as_str()?)
        }
        _ => None,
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

/// The counts in what Prometheus answers to a query, by the label `pod`.
pub fn parse_prometheus(text: &str) -> Result<BTreeMap<String, Count>> {
    let value: Value = serde_json::from_str(text).context("Prometheus の応答を読めません")?;
    let result = value["data"]["result"].as_array();
    let result = result.with_context(|| match value["error"].as_str() {
        Some(error) => format!("Prometheus がエラーを返しました: {error}"),
        None => "Prometheus の応答に結果がありません".to_owned(),
    })?;
    anyhow::ensure!(
        result
            .iter()
            .all(|series| series["metric"]["pod"].is_string()),
        "Prometheus の結果に pod のラベルがありません。sum by (pod) (…) の形にしてください"
    );
    let mut counts: BTreeMap<String, Count> = BTreeMap::new();
    for series in result {
        let number = series["value"][1]
            .as_str()
            .and_then(|text| text.parse().ok());
        let Some((pod, number)) = series["metric"]["pod"].as_str().zip(number) else {
            continue;
        };
        let number: f64 = number;
        if number.is_finite() {
            let count = counts.entry(pod.to_owned()).or_insert(Count {
                value: 0,
                leaving: false,
                written_at: None,
            });
            // Only nothing at all is 0.
            count.value += if number > 0.0 {
                (number.round() as u64).max(1)
            } else {
                0
            };
        }
    }
    Ok(counts)
}

/// Parses what the read-only Redis script in `exec` prints: one JSON object
/// per relay of moq-wasm, or an empty table.
pub fn parse_registry(output: &str) -> Result<BTreeMap<String, Count>> {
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
                Count {
                    value: field("client_sessions")
                        .parse()
                        .with_context(|| format!("{id} の client_sessions を読めません"))?,
                    leaving: field("status") == "draining",
                    written_at: field("updated_at")
                        .parse()
                        .ok()
                        .and_then(|at| Timestamp::from_millisecond(at).ok()),
                },
            ))
        })
        .collect()
}

impl LiveState {
    /// The Pods of a workload that exist now, finished ones left out.
    pub fn pods_of<'a>(&'a self, id: &'a ObjectId) -> impl Iterator<Item = &'a Pod> {
        self.pods
            .iter()
            .filter(move |pod| pod.workload.as_ref() == Some(id) && !pod.finished)
    }

    fn counts(&self) -> Option<&BTreeMap<String, Count>> {
        self.load.as_ref()?.counts.known()
    }

    /// What a Pod carries, or `None` when nobody can tell.
    pub fn load_of(&self, pod: &Pod) -> Option<u64> {
        // What an earlier Pod with its name wrote stays there for a while.
        let own = |count: &&Count| {
            count
                .written_at
                .zip(pod.created_at)
                .is_none_or(|(written, created)| written >= created)
        };
        match self.counts()?.get(&pod.name).filter(own) {
            Some(count) => Some(count.value),
            // Nobody is sent to a Pod before it is Ready.
            None if !pod.ready && !pod.terminating && pod.restarts == 0 => Some(0),
            None => None,
        }
    }

    /// Whether the counts say anything about the Pods of a workload.
    pub fn is_measured(&self, id: &ObjectId) -> bool {
        self.counts()
            .is_some_and(|counts| self.pods_of(id).any(|pod| counts.contains_key(&pod.name)))
    }

    /// What a workload carries, or `None` when any of its Pods is unknown.
    pub fn total_load(&self, id: &ObjectId) -> Option<u64> {
        self.counts()?;
        self.pods_of(id).map(|pod| self.load_of(pod)).sum()
    }

    /// The new Pods of a Deployment did not come up in time.
    pub fn is_overdue(&self, id: &ObjectId) -> bool {
        self.objects
            .get(&id.kind, &id.name)
            .and_then(|object| condition(object, "Progressing"))
            .is_some_and(|condition| condition["reason"] == "ProgressDeadlineExceeded")
    }

    /// The external addresses of a Service or an Ingress.
    pub fn addresses(&self, id: &ObjectId) -> Vec<IpAddr> {
        self.objects
            .get(&id.kind, &id.name)
            .and_then(|object| object["status"]["loadBalancer"]["ingress"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|ingress| ingress["ip"].as_str()?.parse().ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn objects(value: Value) -> ManifestSet {
        serde_json::from_value(value).unwrap()
    }

    fn pod(name: &str, set: &str, hash: &str) -> Value {
        json!({"kind": "Pod", "metadata": {
            "name": name,
            "labels": {"pod-template-hash": hash, "controller-revision-hash": hash},
            "ownerReferences": [{"kind": if set.ends_with(hash) { "ReplicaSet" } else { "StatefulSet" }, "name": set}],
        }})
    }

    #[test]
    fn old_pods_are_told_from_new_ones() {
        let workloads = |seen: u64| {
            objects(json!([
                {"kind": "Deployment", "metadata": {"name": "web", "generation": 4}, "status": {
                    "observedGeneration": seen,
                    "conditions": [{"type": "Progressing", "message": "ReplicaSet \"web-new1\" is progressing."}],
                }},
                {"kind": "StatefulSet", "metadata": {"name": "db", "generation": 1},
                 "status": {"observedGeneration": 1, "updateRevision": "db-b"}},
            ]))
        };
        let pods = objects(json!([
            pod("web-old1-a", "web-old1", "old1"),
            pod("web-new1-b", "web-new1", "new1"),
            pod("db-0", "db", "db-a"),
            pod("db-1", "db", "db-b"),
            // Of another release in the same namespace.
            pod("mail-x-c", "mail-x", "x"),
        ]));
        let current = |seen| -> Vec<(String, Option<bool>)> {
            Pod::of(&workloads(seen), &pods)
                .into_iter()
                .map(|pod| (pod.name, pod.is_current))
                .collect()
        };
        assert_eq!(
            current(4),
            [
                ("db-0".to_owned(), Some(false)),
                ("db-1".to_owned(), Some(true)),
                ("web-new1-b".to_owned(), Some(true)),
                ("web-old1-a".to_owned(), Some(false)),
            ]
        );
        assert!(
            current(3)
                .iter()
                .filter(|(name, _)| name.starts_with("web"))
                .all(|(_, current)| *current == Some(false))
        );
    }

    #[test]
    fn counts_from_prometheus() {
        let answer = |result: Value| json!({"status": "success", "data": {"result": result}});
        let counts = parse_prometheus(
            &answer(json!([
                {"metric": {"pod": "web-a"}, "value": [1.0, "12.4"]},
                {"metric": {"pod": "web-b"}, "value": [1.0, "NaN"]},
                {"metric": {"pod": "web-c"}, "value": [1.0, "0.01"]},
            ]))
            .to_string(),
        )
        .unwrap();
        assert_eq!(counts["web-a"].value, 12);
        assert_eq!(counts["web-c"].value, 1);
        assert!(!counts.contains_key("web-b"));
        let without = answer(json!([{"metric": {}, "value": [1.0, "3"]}])).to_string();
        assert!(parse_prometheus(&without).is_err());
        assert!(parse_prometheus(r#"{"status": "error", "error": "parse error"}"#).is_err());
    }
}
