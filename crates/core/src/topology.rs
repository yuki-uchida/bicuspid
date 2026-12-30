//! What a release runs, how connections come in, and who calls whom. Read from
//! what Kubernetes defines, so it holds for any chart.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::{
    live::{LiveState, Resources},
    object::{ManifestSet, ObjectId},
};

pub type Labels = BTreeMap<String, String>;

/// The kinds whose Pods run until somebody stops them.
pub const WORKLOADS: [&str; 3] = ["Deployment", "StatefulSet", "DaemonSet"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Topology {
    pub workloads: BTreeMap<ObjectId, Workload>,
    pub services: BTreeMap<String, Service>,
    /// Where connections come in.
    pub entries: Vec<Entry>,
    /// The workloads and the Services their settings name.
    pub calls: BTreeSet<(ObjectId, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workload {
    pub id: ObjectId,
    pub replicas: u32,
    pub image: String,
    /// Of its Pods.
    pub labels: Labels,
    pub node_selector: Labels,
    pub requests: Resources,
    /// Its Pods share no node with those that have these labels.
    apart: Option<Labels>,
    /// Two Pods with the same one never share a node.
    host_ports: BTreeSet<u64>,
    pub min_zones: Option<u64>,
    pub rollout: Rollout,
    /// The Pods of a StatefulSet below this number keep the old template.
    pub partition: u32,
    pub grace_secs: u64,
    pub template: Value,
}

/// How new Pods take over from old ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rollout {
    /// All of them stop before the first new one starts.
    Recreate,
    /// At most `surge` more, and `unavailable` fewer, than there should be.
    Rolling { surge: u32, unavailable: u32 },
    /// They stay as they are until somebody deletes them.
    OnDelete,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Service {
    pub name: String,
    pub kind: String,
    pub selector: Labels,
    /// It leads to this Pod only.
    pub pod: Option<String>,
    pub is_headless: bool,
    pub client_ip_affinity: bool,
    pub ports: Vec<u64>,
    pub targets: BTreeSet<ObjectId>,
}

/// An Ingress, or a Service that is no part of one.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: ObjectId,
    /// Otherwise it is a Service that nobody in the release calls.
    pub is_outside: bool,
    pub services: BTreeSet<String>,
    pub ports: Vec<u64>,
    pub hosts: Vec<String>,
}

impl Workload {
    pub fn name(&self) -> &str {
        &self.id.name
    }

    pub fn version(&self) -> String {
        version(&self.image)
    }

    /// Its Pods have names that do not change.
    pub fn is_stateful(&self) -> bool {
        self.id.kind == "StatefulSet"
    }

    /// Two of its Pods never share a node.
    pub fn is_one_per_node(&self) -> bool {
        self.id.kind == "DaemonSet" || self.apart.is_some() || !self.host_ports.is_empty()
    }

    /// A Pod of this cannot run where a Pod of `other` does.
    pub fn avoids(&self, other: &Self) -> bool {
        self.is_one_per_node() && self.id == other.id
            || self
                .apart
                .as_ref()
                .is_some_and(|labels| selects(labels, &other.labels))
            || !self.host_ports.is_disjoint(&other.host_ports)
    }

    /// The kinds of disk its Pods ask for.
    pub fn storage_classes(&self) -> BTreeSet<&str> {
        self.template["spec"]["volumes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|volume| volume.pointer("/ephemeral/volumeClaimTemplate/spec"))
            .map(|claim| claim["storageClassName"].as_str().unwrap_or("既定"))
            .collect()
    }

    /// The objects its Pods read or run as.
    pub fn uses(&self) -> BTreeSet<ObjectId> {
        let mut found = BTreeSet::new();
        uses(&self.template["spec"], &mut found);
        found
    }

    pub fn has_readiness_probe(&self) -> bool {
        self.template["spec"]["containers"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|container| container["readinessProbe"].is_object())
    }

    fn parse(id: &ObjectId, value: &Value, live: Option<&LiveState>) -> Self {
        let template = value
            .pointer("/spec/template")
            .cloned()
            .unwrap_or(Value::Null);
        let pod = &template["spec"];
        let (node_selector, requests) = (node_selector(pod), requests(pod));
        let labels = labels(&template["metadata"]["labels"]);
        let replicas = replicas(id, value, live, &node_selector, &requests);
        Self {
            replicas,
            image: pod["containers"][0]["image"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            apart: keeps_apart(pod, &labels),
            host_ports: host_ports(pod),
            min_zones: pod["topologySpreadConstraints"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|constraint| constraint["minDomains"].as_u64()),
            rollout: Rollout::parse(&id.kind, &value["spec"], replicas),
            partition: value["spec"]["updateStrategy"]["rollingUpdate"]["partition"]
                .as_u64()
                .and_then(|partition| partition.try_into().ok())
                .unwrap_or(0),
            grace_secs: pod["terminationGracePeriodSeconds"].as_u64().unwrap_or(30),
            id: id.clone(),
            labels,
            node_selector,
            requests,
            template,
        }
    }
}

/// How many Pods there should be. What the chart leaves out, an autoscaler or
/// the number of nodes decides, so the cluster has the answer.
fn replicas(
    id: &ObjectId,
    value: &Value,
    live: Option<&LiveState>,
    labels: &Labels,
    requests: &Resources,
) -> u32 {
    let actual = live.and_then(|live| live.objects.get(&id.kind, &id.name));
    let count = if id.kind == "DaemonSet" {
        let wanted = |value: &Value| value["status"]["desiredNumberScheduled"].as_u64();
        let nodes = || {
            let nodes = live?.nodes.known()?.iter();
            Some(nodes.filter(|node| node.takes(labels, requests)).count() as u64)
        };
        wanted(value).or_else(|| wanted(actual?)).or_else(nodes)
    } else {
        let wanted = |value: &Value| value["spec"]["replicas"].as_u64();
        wanted(value).or_else(|| wanted(actual?))
    };
    count.unwrap_or(1).try_into().unwrap_or(u32::MAX)
}

impl Rollout {
    fn parse(kind: &str, spec: &Value, replicas: u32) -> Self {
        let strategy = match kind {
            "Deployment" => &spec["strategy"],
            _ => &spec["updateStrategy"],
        };
        match strategy["type"].as_str() {
            Some("Recreate") => return Self::Recreate,
            Some("OnDelete") => return Self::OnDelete,
            _ => {}
        }
        let given = |name: &str| &strategy["rollingUpdate"][name];
        let (surge, unavailable) = match kind {
            "Deployment" => (
                share(given("maxSurge"), replicas, true).unwrap_or_else(|| replicas.div_ceil(4)),
                share(given("maxUnavailable"), replicas, false).unwrap_or(replicas / 4),
            ),
            _ => (
                share(given("maxSurge"), replicas, true).unwrap_or(0),
                share(given("maxUnavailable"), replicas, kind == "DaemonSet").unwrap_or(1),
            ),
        };
        Self::Rolling {
            surge,
            // Kubernetes does this, or nothing would ever move.
            unavailable: if surge == 0 {
                unavailable.max(1)
            } else {
                unavailable
            },
        }
    }
}

/// A number, or a share of `whole` such as `25%`.
fn share(value: &Value, whole: u32, round_up: bool) -> Option<u32> {
    if let Some(number) = value.as_u64() {
        return number.try_into().ok();
    }
    let percent: u64 = value.as_str()?.strip_suffix('%')?.parse().ok()?;
    let part = u64::from(whole) * percent;
    let rounded = if round_up {
        part.div_ceil(100)
    } else {
        part / 100
    };
    rounded.try_into().ok()
}

fn labels(value: &Value) -> Labels {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
}

/// Nothing selects by an empty selector here.
fn selects(selector: &Labels, labels: &Labels) -> bool {
    !selector.is_empty()
        && selector
            .iter()
            .all(|(key, value)| labels.get(key) == Some(value))
}

fn host_ports(pod: &Value) -> BTreeSet<u64> {
    let on_host = pod["hostNetwork"] == true;
    pod["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|container| container["ports"].as_array())
        .flatten()
        .filter_map(|port| match port["hostPort"].as_u64() {
            None if on_host => port["containerPort"].as_u64(),
            port => port,
        })
        .collect()
}

/// The labels of a rule that keeps Pods like this one on nodes of their own.
fn keeps_apart(pod: &Value, own: &Labels) -> Option<Labels> {
    let rules =
        &pod["affinity"]["podAntiAffinity"]["requiredDuringSchedulingIgnoredDuringExecution"];
    rules
        .as_array()?
        .iter()
        .filter(|rule| rule["topologyKey"] == "kubernetes.io/hostname")
        .map(|rule| labels(&rule["labelSelector"]["matchLabels"]))
        .find(|labels| selects(labels, own))
}

pub(crate) fn node_selector(pod: &Value) -> Labels {
    labels(&pod["nodeSelector"])
}

/// What the scheduler looks for on a node. A container that only has a limit
/// asks for as much.
pub(crate) fn requests(pod: &Value) -> Resources {
    let mut sum = Resources::default();
    for container in pod["containers"].as_array().into_iter().flatten() {
        let resources = &container["resources"];
        let asked = |name: &str| match &resources["requests"][name] {
            Value::Null => resources["limits"][name].clone(),
            asked => asked.clone(),
        };
        let asked = Resources::parse(&json!({"cpu": asked("cpu"), "memory": asked("memory")}));
        sum.cpu_millis += asked.cpu_millis;
        sum.memory += asked.memory;
    }
    sum
}

impl Service {
    const POD_NAME: &str = "statefulset.kubernetes.io/pod-name";

    fn parse(name: &str, value: &Value, workloads: &BTreeMap<ObjectId, Workload>) -> Self {
        let spec = &value["spec"];
        let mut selector = labels(&spec["selector"]);
        let pod = selector.remove(Self::POD_NAME);
        let behind = |workload: &Workload| match &pod {
            // Kubernetes puts the name on the Pod, not on the template.
            Some(pod) => pod
                .strip_prefix(workload.name())
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|ordinal| ordinal.parse::<u32>().is_ok()),
            None => selects(&selector, &workload.labels),
        };
        Self {
            name: name.to_owned(),
            kind: spec["type"].as_str().unwrap_or("ClusterIP").to_owned(),
            is_headless: spec["clusterIP"] == "None",
            client_ip_affinity: spec["sessionAffinity"] == "ClientIP",
            ports: spec["ports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|port| port["port"].as_u64())
                .collect::<BTreeSet<_>>() // QUIC and TCP on 443 are one door
                .into_iter()
                .collect(),
            targets: workloads
                .values()
                .filter(|workload| behind(workload))
                .map(|workload| workload.id.clone())
                .collect(),
            selector,
            pod,
        }
    }

    pub fn is_outside(&self) -> bool {
        matches!(self.kind.as_str(), "LoadBalancer" | "NodePort")
    }

    /// What a label says about which program it is, as opposed to which version
    /// or colour of it.
    fn names_program(label: &str) -> bool {
        let last = label.rsplit('/').next().unwrap_or(label);
        matches!(last, "name" | "app" | "component" | "k8s-app")
    }

    /// Whether this would lead to `workload` if only its version or colour were
    /// another: the other half of a blue/green pair.
    fn almost_selects(&self, workload: &Workload) -> bool {
        let same = |(key, value): (&String, &String)| workload.labels.get(key) == Some(value);
        let (named, others): (Vec<_>, Vec<_>) = self
            .selector
            .iter()
            .partition(|(key, _)| Self::names_program(key));
        !named.is_empty()
            && named.into_iter().all(same)
            && others
                .iter()
                .all(|(key, _)| workload.labels.contains_key(*key))
            && !selects(&self.selector, &workload.labels)
    }
}

impl Topology {
    /// `live` answers what the manifests leave open.
    pub fn new(manifests: &ManifestSet, live: Option<&LiveState>) -> Self {
        let workloads: BTreeMap<ObjectId, Workload> = manifests
            .iter()
            .filter(|(id, _)| WORKLOADS.contains(&id.kind.as_str()))
            .map(|(id, value)| (id.clone(), Workload::parse(id, value, live)))
            .collect();
        let services: BTreeMap<String, Service> = manifests
            .of_kind("Service")
            .map(|(name, value)| (name.to_owned(), Service::parse(name, value, &workloads)))
            .collect();
        let calls = calls(manifests, &workloads);
        let entries = entries(manifests, &services, &calls);
        Self {
            workloads,
            services,
            entries,
            calls,
        }
    }

    pub fn now(live: &LiveState) -> Self {
        Self::new(&live.objects, Some(live))
    }

    pub fn running(&self) -> impl Iterator<Item = &Workload> {
        self.workloads
            .values()
            .filter(|workload| workload.replicas > 0)
    }

    fn is_running(&self, id: &ObjectId) -> bool {
        self.workloads
            .get(id)
            .is_some_and(|workload| workload.replicas > 0)
    }

    pub fn entry(&self, id: &ObjectId) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == *id)
    }

    /// The running workloads behind an entry.
    pub fn behind(&self, entry: &Entry) -> BTreeSet<&ObjectId> {
        entry
            .services
            .iter()
            .filter_map(|name| self.services.get(name))
            .flat_map(|service| &service.targets)
            .filter(|id| self.is_running(id))
            .collect()
    }

    /// Where every address leads: the Services for several Pods, and the
    /// entries.
    pub fn doors(&self) -> BTreeMap<ObjectId, BTreeSet<&ObjectId>> {
        let services = self
            .services
            .values()
            .filter(|service| service.pod.is_none() && !service.is_headless)
            .map(|service| {
                let targets = service.targets.iter();
                (
                    ObjectId::new("Service", service.name.clone()),
                    targets.filter(|id| self.is_running(id)).collect(),
                )
            });
        let entries = self
            .entries
            .iter()
            .map(|entry| (entry.id.clone(), self.behind(entry)));
        services.chain(entries).collect()
    }

    /// The running workloads that new connections reach.
    pub fn serving(&self) -> BTreeSet<&ObjectId> {
        let direct = self
            .services
            .values()
            .filter(|service| service.pod.is_some() && service.is_outside())
            .flat_map(|service| &service.targets)
            .filter(|id| self.is_running(id) && !self.is_standby(id));
        self.entries
            .iter()
            .flat_map(|entry| self.behind(entry))
            .chain(direct)
            .collect()
    }

    /// A Service leads to its other half, and nothing to this one.
    pub fn is_standby(&self, id: &ObjectId) -> bool {
        let Some(workload) = self.workloads.get(id) else {
            return false;
        };
        let shared = || {
            self.services
                .values()
                .filter(|service| service.pod.is_none() && !service.is_headless)
        };
        !shared().any(|service| service.targets.contains(id))
            && shared().any(|service| service.almost_selects(workload))
    }

    /// The external address a Pod has for itself.
    pub fn own_service(&self, pod: &str) -> Option<&Service> {
        self.services
            .values()
            .find(|service| service.pod.as_deref() == Some(pod) && service.is_outside())
    }
}

/// The Services an Ingress leads to.
fn backends(ingress: &Value) -> BTreeSet<String> {
    let spec = &ingress["spec"];
    let paths = spec["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|rule| rule["http"]["paths"].as_array())
        .flatten()
        .map(|path| &path["backend"]);
    std::iter::once(&spec["defaultBackend"])
        .chain(paths)
        .filter_map(|backend| backend["service"]["name"].as_str())
        .map(str::to_owned)
        .collect()
}

fn entries(
    manifests: &ManifestSet,
    services: &BTreeMap<String, Service>,
    calls: &BTreeSet<(ObjectId, String)>,
) -> Vec<Entry> {
    let mut entries: Vec<Entry> = manifests
        .of_kind("Ingress")
        .map(|(name, value)| Entry {
            id: ObjectId::new("Ingress", name),
            is_outside: true,
            services: backends(value),
            ports: vec![if value["spec"]["tls"].is_array() {
                443
            } else {
                80
            }],
            hosts: value["spec"]["rules"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|rule| rule["host"].as_str().map(str::to_owned))
                .collect(),
        })
        .collect();
    let behind: BTreeSet<String> = entries
        .iter()
        .flat_map(|entry| entry.services.clone())
        .collect();
    let of = |service: &Service, is_outside| Entry {
        id: ObjectId::new("Service", service.name.clone()),
        is_outside,
        services: [service.name.clone()].into(),
        ports: service.ports.clone(),
        hosts: Vec::new(),
    };
    let shared = || {
        services.values().filter(|service| {
            service.pod.is_none() && !service.selector.is_empty() && !behind.contains(&service.name)
        })
    };
    entries.extend(
        shared()
            .filter(|service| service.is_outside())
            .map(|service| of(service, true)),
    );
    let has_direct = services
        .values()
        .any(|service| service.pod.is_some() && service.is_outside());
    if entries.is_empty() && !has_direct {
        // Whoever connects is outside the release, if not outside the cluster.
        let called: BTreeSet<&str> = calls.iter().map(|(_, service)| service.as_str()).collect();
        entries.extend(
            shared()
                .filter(|service| !service.is_headless && !called.contains(service.name.as_str()))
                .filter(|service| !service.targets.is_empty())
                .map(|service| of(service, false)),
        );
    }
    entries
}

/// What decides which image it is: the digest when there is one.
pub fn image_tag(image: &str) -> &str {
    image.split_once('@').map_or_else(
        || named_tag(image).unwrap_or("latest"),
        |(_, digest)| digest,
    )
}

fn named_tag(name: &str) -> Option<&str> {
    let last = name.rsplit('/').next()?;
    Some(last.split_once(':')?.1)
}

/// What people call it: the tag, or the start of the digest.
pub fn version(image: &str) -> String {
    let name = image.split('@').next().unwrap_or(image);
    short(named_tag(name).unwrap_or_else(|| image_tag(image)))
}

/// Digests and commit hashes say as much with their first characters.
pub fn short(tag: &str) -> String {
    let tag = tag.strip_prefix("sha256:").unwrap_or(tag);
    if tag.len() >= 40 && tag.chars().all(|c| c.is_ascii_hexdigit()) {
        tag[..12].to_owned()
    } else {
        tag.to_owned()
    }
}

pub(crate) fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next().unwrap_or(v6);
    }
    authority.split(':').next().unwrap_or(authority)
}

/// The names in the settings that could be a Service: what stands in a URL or
/// before a port, and the full names of the cluster.
fn names<'a>(value: &'a Value, found: &mut BTreeSet<&'a str>) {
    match value {
        Value::String(text) => {
            for word in text.split(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ',' | ';' | '=' | '(' | ')')
            }) {
                if word.contains(':') || word.contains(".svc") {
                    found.extend(service_name(word));
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| names(item, found)),
        Value::Object(map) => map.values().for_each(|item| names(item, found)),
        _ => {}
    }
}

/// The first part of the host in `user:password@db.shop.svc:5432/x`.
fn service_name(word: &str) -> Option<&str> {
    let rest = word.split_once("://").map_or(word, |(_, rest)| rest);
    let authority = rest.split('/').next()?;
    let host = host_of(authority.rsplit('@').next()?);
    host.split('.').next().filter(|name| !name.is_empty())
}

/// Whether a variable of this name may hold a bare host name.
fn holds_host(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    [
        "HOST", "ADDR", "SERVER", "SERVICE", "ENDPOINT", "UPSTREAM", "URL", "BROKER",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// The settings, Secrets, disks and accounts a Pod template names.
fn uses(value: &Value, found: &mut BTreeSet<ObjectId>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| uses(item, found)),
        Value::Object(map) => {
            for (key, item) in map {
                let (kind, name) = match key.as_str() {
                    "configMap" | "configMapRef" | "configMapKeyRef" => {
                        ("ConfigMap", &item["name"])
                    }
                    "secretRef" | "secretKeyRef" => ("Secret", &item["name"]),
                    "secret" if item["secretName"].is_string() => ("Secret", &item["secretName"]),
                    "secret" => ("Secret", &item["name"]),
                    "persistentVolumeClaim" => ("PersistentVolumeClaim", &item["claimName"]),
                    "serviceAccountName" => ("ServiceAccount", item),
                    _ => ("", &Value::Null),
                };
                found.extend(name.as_str().map(|name| ObjectId::new(kind, name)));
                uses(item, found);
            }
        }
        _ => {}
    }
}

/// Who is set up to call whom, read from the settings of the containers. A
/// caller that learns the address some other way is not in it.
fn calls(
    manifests: &ManifestSet,
    workloads: &BTreeMap<ObjectId, Workload>,
) -> BTreeSet<(ObjectId, String)> {
    let mut calls = BTreeSet::new();
    for workload in workloads.values() {
        let mut found = BTreeSet::new();
        for container in ["initContainers", "containers"]
            .iter()
            .filter_map(|list| workload.template["spec"][list].as_array())
            .flatten()
        {
            for variable in container["env"].as_array().into_iter().flatten() {
                names(&variable["value"], &mut found);
                if variable["name"].as_str().is_some_and(holds_host) {
                    found.extend(variable["value"].as_str().and_then(service_name));
                }
            }
            names(&container["command"], &mut found);
            names(&container["args"], &mut found);
        }
        let used = workload.uses();
        for config in used.iter().filter(|id| id.kind == "ConfigMap") {
            if let Some(config) = manifests.get(&config.kind, &config.name) {
                names(&config["data"], &mut found);
            }
        }
        calls.extend(
            found
                .into_iter()
                .filter(|name| manifests.get("Service", name).is_some())
                .map(|name| (workload.id.clone(), name.to_owned())),
        );
    }
    calls
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(objects: Value) -> ManifestSet {
        serde_json::from_value(objects).unwrap()
    }

    fn deployment(name: &str, labels: Value, env: Value) -> Value {
        json!({"kind": "Deployment", "metadata": {"name": name}, "spec": {
            "replicas": 3,
            "selector": {"matchLabels": labels},
            "template": {"metadata": {"labels": labels}, "spec": {"containers": [
                {"image": format!("example/{name}:1"), "env": env}
            ]}}
        }})
    }

    fn service(name: &str, kind: &str, selector: Value) -> Value {
        json!({"kind": "Service", "metadata": {"name": name},
            "spec": {"type": kind, "selector": selector, "ports": [{"port": 80}]}})
    }

    fn names_of(ids: &BTreeSet<&ObjectId>) -> Vec<String> {
        ids.iter().map(|id| id.name.clone()).collect()
    }

    #[test]
    fn image_tags() {
        assert_eq!(image_tag("ghcr.io/example/shop/web:abc"), "abc");
        assert_eq!(image_tag("localhost:5000/web"), "latest");
        assert_eq!(image_tag("redis:8@sha256:12"), "sha256:12");
        let digest = format!("sha256:{}", "2838d5524559".repeat(6));
        assert_eq!(version(&format!("redis:8.8.0@{digest}")), "8.8.0");
        assert_eq!(version(&format!("example/web@{digest}")), "2838d5524559");
        assert_eq!(version("localhost:5000/web"), "latest");
    }

    #[test]
    fn hosts() {
        assert_eq!(
            host_of("https://shop.example.com:443/path"),
            "shop.example.com"
        );
        assert_eq!(host_of("shop.example.com"), "shop.example.com");
        assert_eq!(host_of("http://[::1]:4433"), "::1");
    }

    /// Ingress → web → api → db, with the names a chart would give them.
    #[test]
    fn a_web_shop() {
        let topology = Topology::new(
            &set(json!([
                deployment("web", json!({"app": "web"}), json!([{"name": "API", "value": "http://api:8080/v1"}])),
                deployment("api", json!({"app": "api"}), json!([
                    {"name": "DB_HOST", "value": "db"},
                    {"name": "CACHE", "value": "cache.shop.svc.cluster.local:6379"},
                    {"name": "MODE", "value": "api"},
                ])),
                deployment("db", json!({"app": "db"}), json!([])),
                deployment("cache", json!({"app": "cache"}), json!([])),
                service("web", "NodePort", json!({"app": "web"})),
                service("api", "ClusterIP", json!({"app": "api"})),
                service("db", "ClusterIP", json!({"app": "db"})),
                service("cache", "ClusterIP", json!({"app": "cache"})),
                {"kind": "Ingress", "metadata": {"name": "web"}, "spec": {"rules": [
                    {"host": "shop.example.com", "http": {"paths": [{"backend": {"service": {"name": "web"}}}]}}
                ]}},
            ])),
            None,
        );
        // The Service behind the Ingress is not a second way in.
        assert_eq!(topology.entries.len(), 1);
        assert_eq!(topology.entries[0].id, ObjectId::new("Ingress", "web"));
        assert_eq!(topology.entries[0].hosts, ["shop.example.com"]);
        assert_eq!(names_of(&topology.serving()), ["web"]);
        let calls: Vec<String> = topology
            .calls
            .iter()
            .map(|(from, to)| format!("{} → {to}", from.name))
            .collect();
        assert_eq!(calls, ["api → cache", "api → db", "web → api"]);
        assert!(!topology.is_standby(&ObjectId::new("Deployment", "db")));
    }

    #[test]
    fn the_other_half_of_a_pair_waits() {
        let labels = |color: &str| json!({"app": "chat", "color": color});
        let objects = |selected: &str| {
            set(json!([
                deployment("chat-blue", labels("blue"), json!([])),
                deployment("chat-green", labels("green"), json!([])),
                deployment("mail", json!({"app": "mail", "color": "red"}), json!([])),
                service("chat", "LoadBalancer", labels(selected)),
            ]))
        };
        let green = ObjectId::new("Deployment", "chat-green");
        let blue = Topology::new(&objects("blue"), None);
        assert_eq!(names_of(&blue.serving()), ["chat-blue"]);
        assert!(blue.is_standby(&green));
        assert!(!blue.is_standby(&ObjectId::new("Deployment", "mail")));
        let switched = Topology::new(&objects("green"), None);
        assert_eq!(names_of(&switched.serving()), ["chat-green"]);
        assert!(!switched.is_standby(&green));
    }

    #[test]
    fn without_a_way_in_from_outside_the_one_nobody_calls_is_it() {
        let topology = Topology::new(
            &set(json!([
                deployment(
                    "api",
                    json!({"app": "api"}),
                    json!([{"name": "DB", "value": "postgres://app@db:5432/x"}])
                ),
                deployment("db", json!({"app": "db"}), json!([])),
                service("api", "ClusterIP", json!({"app": "api"})),
                service("db", "ClusterIP", json!({"app": "db"})),
            ])),
            None,
        );
        assert_eq!(names_of(&topology.serving()), ["api"]);
        assert!(!topology.entries[0].is_outside);
    }

    #[test]
    fn how_pods_take_over() {
        let rollout = |kind: &str, spec: Value, replicas| Rollout::parse(kind, &spec, replicas);
        let rolling = |surge, unavailable| Rollout::Rolling { surge, unavailable };
        assert_eq!(rollout("Deployment", json!({}), 3), rolling(1, 0));
        assert_eq!(rollout("Deployment", json!({}), 10), rolling(3, 2));
        assert_eq!(rollout("StatefulSet", json!({}), 3), rolling(0, 1));
        let none = json!({"strategy": {"rollingUpdate": {"maxSurge": 0, "maxUnavailable": "10%"}}});
        assert_eq!(rollout("Deployment", none, 3), rolling(0, 1));
        assert_eq!(
            rollout("Deployment", json!({"strategy": {"type": "Recreate"}}), 3),
            Rollout::Recreate
        );
    }
}
