//! The relay topology of a moq-wasm release: which groups run, and which of
//! them the shared address sends new clients to.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::{
    live::Resources,
    object::{ManifestSet, component},
};

const GROUP_LABEL: &str = "moq-wasm.io/relay-group";
/// The relay's own default of `RELAY_DRAIN_TIMEOUT_SECS`.
const DEFAULT_DRAIN_SECS: u64 = 30;
/// Before GOAWAY the relay waits up to 1 s, and after the drain up to 3 s for
/// the last packets (docs/architecture/relay/architecture.md, "Shutdown").
const DRAIN_MARGIN_SECS: u64 = 4;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Topology {
    pub groups: BTreeMap<String, RelayGroup>,
    pub shared: Option<SharedAddress>,
    pub redis: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelayGroup {
    pub name: String,
    pub stateful_set: String,
    pub replicas: u32,
    pub image: String,
    /// `RELAY_PUBLIC_HOST`, with `$(POD_INDEX)` not expanded.
    pub public_host: Option<String>,
    pub node_selector: BTreeMap<String, String>,
    pub drain_secs: u64,
    pub grace_secs: u64,
    pub headless: String,
    pub min_zones: Option<u64>,
    pub requests: Resources,
    /// A disk cache volume is deleted with its Pod.
    pub disk_cache: bool,
    pub self_signed: bool,
    pub template: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SharedAddress {
    pub service: String,
    /// `None` sends clients to every group.
    pub group: Option<String>,
    pub client_ip_affinity: bool,
    pub port: u64,
}

impl RelayGroup {
    pub fn tag(&self) -> &str {
        image_tag(&self.image)
    }

    pub fn pod(&self, ordinal: u32) -> String {
        format!("{}-{ordinal}", self.stateful_set)
    }

    pub fn pods(&self) -> impl Iterator<Item = String> + '_ {
        (0..self.replicas).map(|ordinal| self.pod(ordinal))
    }

    /// The public `host:port` of every relay in the group.
    pub fn public_hosts(&self) -> Vec<String> {
        self.public_host.as_deref().map_or_else(Vec::new, |host| {
            (0..self.replicas)
                .map(|ordinal| host.replace("$(POD_INDEX)", &ordinal.to_string()))
                .collect()
        })
    }

    /// The kinds of disk its relays ask for.
    pub fn storage_classes(&self) -> BTreeSet<&str> {
        self.template["spec"]["volumes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|volume| volume.pointer("/ephemeral/volumeClaimTemplate/spec"))
            .map(|claim| claim["storageClassName"].as_str().unwrap_or("既定"))
            .collect()
    }

    /// The longest a relay of this group takes to stop.
    pub fn stop_secs(&self) -> u64 {
        self.drain_secs + DRAIN_MARGIN_SECS
    }

    /// Whether `host` (no port) names relay `ordinal` of this group.
    fn is_named(&self, ordinal: u32, host: &str) -> bool {
        host.strip_prefix(self.pod(ordinal).as_str())
            .is_some_and(|rest| rest.starts_with(&format!(".{}", self.headless)))
            || self.public_host.as_deref().is_some_and(|pattern| {
                host_of(&pattern.replace("$(POD_INDEX)", &ordinal.to_string())) == host
            })
    }
}

impl Topology {
    pub fn from_manifests(manifests: &ManifestSet) -> Self {
        let relay_sets = manifests
            .of_kind("StatefulSet")
            .filter(|(_, value)| component(value) == Some("relay"));
        let groups: BTreeMap<_, _> = relay_sets
            .map(|(name, value)| {
                let group = relay_group(name, value);
                (group.name.clone(), group)
            })
            .collect();
        let shared = manifests
            .of_kind("Service")
            .find_map(|(name, value)| shared_address(name, value));
        let redis = manifests
            .of_kind("Deployment")
            .any(|(_, value)| component(value) == Some("redis"));
        Self {
            groups,
            shared,
            redis,
        }
    }

    pub fn running(&self) -> impl Iterator<Item = &RelayGroup> {
        self.groups.values().filter(|group| group.replicas > 0)
    }

    /// The running groups new clients reach. Without a shared address each
    /// relay is reached by its own name, so every running group serves.
    pub fn serving(&self) -> BTreeSet<&str> {
        let target = self
            .shared
            .as_ref()
            .and_then(|shared| shared.group.as_deref());
        self.running()
            .map(|group| group.name.as_str())
            .filter(|name| target.is_none_or(|target| target == *name))
            .collect()
    }

    pub fn relays(&self) -> u32 {
        self.groups.values().map(|group| group.replicas).sum()
    }

    /// The group and ordinal a relay URL or `host:port` names, whether or not
    /// that relay runs.
    pub fn relay_named(&self, url: &str) -> Option<(&RelayGroup, u32)> {
        let host = host_of(url);
        // One past the highest count, so that a relay scaled away still matches.
        self.groups.values().find_map(|group| {
            (0..64)
                .find(|ordinal| group.is_named(*ordinal, host))
                .map(|ordinal| (group, ordinal))
        })
    }
}

pub fn image_tag(image: &str) -> &str {
    if let Some((_, digest)) = image.split_once('@') {
        return digest;
    }
    image
        .rsplit_once('/')
        .map_or(image, |(_, last)| last)
        .split_once(':')
        .map_or("latest", |(_, tag)| tag)
}

pub(crate) fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next().unwrap_or(v6);
    }
    authority.split(':').next().unwrap_or(authority)
}

fn relay_group(stateful_set: &str, value: &Value) -> RelayGroup {
    let template = value
        .pointer("/spec/template")
        .cloned()
        .unwrap_or(Value::Null);
    let pod = &template["spec"];
    let container = &pod["containers"][0];
    let env = |name: &str| -> Option<&str> {
        container["env"]
            .as_array()?
            .iter()
            .rfind(|entry| entry["name"] == name)?["value"]
            .as_str()
    };
    let volume_secret = |volume: &str| {
        pod["volumes"]
            .as_array()?
            .iter()
            .find(|entry| entry["name"] == volume)?
            .pointer("/secret/secretName")?
            .as_str()
    };
    RelayGroup {
        name: template["metadata"]["labels"][GROUP_LABEL]
            .as_str()
            .unwrap_or("main")
            .to_owned(),
        stateful_set: stateful_set.to_owned(),
        replicas: value
            .pointer("/spec/replicas")
            .map_or(1, |replicas| replicas.as_u64().unwrap_or(1))
            .try_into()
            .unwrap_or(u32::MAX),
        image: container["image"].as_str().unwrap_or_default().to_owned(),
        public_host: env("RELAY_PUBLIC_HOST")
            .filter(|host| !host.is_empty())
            .map(str::to_owned),
        node_selector: node_selector(pod),
        drain_secs: env("RELAY_DRAIN_TIMEOUT_SECS")
            .and_then(|secs| secs.parse().ok())
            .unwrap_or(DEFAULT_DRAIN_SECS),
        grace_secs: pod["terminationGracePeriodSeconds"].as_u64().unwrap_or(30),
        headless: value
            .pointer("/spec/serviceName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        min_zones: pod["topologySpreadConstraints"][0]["minDomains"].as_u64(),
        requests: requests(pod),
        disk_cache: env("RELAY_DISK_CACHE_DIR").is_some(),
        self_signed: volume_secret("tls").is_some()
            && volume_secret("tls") == volume_secret("inner-tls"),
        template,
    }
}

pub(crate) fn node_selector(pod: &Value) -> BTreeMap<String, String> {
    pod["nodeSelector"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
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

/// The Service over all relays, or over all relays of one group. The Services
/// of single relays select a Pod name, the headless one has no cluster IP.
fn shared_address(name: &str, value: &Value) -> Option<SharedAddress> {
    let spec = value.get("spec")?;
    let selector = spec.get("selector")?.as_object()?;
    if selector.get("app.kubernetes.io/name")?.as_str()? != "relay"
        || selector.contains_key("statefulset.kubernetes.io/pod-name")
        || spec.get("clusterIP").and_then(Value::as_str) == Some("None")
    {
        return None;
    }
    Some(SharedAddress {
        service: name.to_owned(),
        group: selector
            .get(GROUP_LABEL)
            .and_then(Value::as_str)
            .map(str::to_owned),
        client_ip_affinity: spec.get("sessionAffinity").and_then(Value::as_str) == Some("ClientIP"),
        port: spec["ports"][0]["port"].as_u64().unwrap_or(443),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_tags() {
        assert_eq!(image_tag("ghcr.io/nttcom/moq-wasm/relay:abc"), "abc");
        assert_eq!(image_tag("localhost:5000/relay"), "latest");
        assert_eq!(image_tag("redis:8@sha256:12"), "sha256:12");
    }

    #[test]
    fn hosts() {
        assert_eq!(
            host_of("https://relay-0.example.com:443/path"),
            "relay-0.example.com"
        );
        assert_eq!(host_of("relay.example.com"), "relay.example.com");
        assert_eq!(host_of("moqt://[::1]:4433"), "::1");
    }
}
