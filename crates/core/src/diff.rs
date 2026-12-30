//! What changes between two sets of manifests, and what Kubernetes does about it.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    object::{ManifestSet, ObjectId},
    topology::WORKLOADS,
};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ObjectChange {
    pub id: ObjectId,
    pub action: Action,
    pub effect: Effect,
    pub fields: Vec<FieldChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Create,
    Update,
    Delete,
    /// Terraform deletes and creates it anew.
    Replace,
}

/// What an operator would notice, most disruptive first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// The API server refuses the update.
    Rejected,
    /// A volume claim goes, and with it the data.
    DataDeleted,
    /// A workload goes.
    Stopped,
    /// The Pods are replaced.
    Restarted,
    /// An address goes, and whoever uses it is cut off from it.
    Closed,
    /// An address leads to other Pods.
    Redirected,
    /// Another set of senders gets through.
    Filtered,
    /// Only the number of Pods changes.
    Scaled,
    /// New Pods start.
    Started,
    /// Bicuspid does not know what this does.
    Unexplained,
    /// Nothing that runs is touched.
    Settings,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldChange {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

pub fn diff(before: &ManifestSet, after: &ManifestSet) -> Vec<ObjectChange> {
    let ids: BTreeSet<&ObjectId> = before
        .iter()
        .chain(after.iter())
        .map(|(id, _)| id)
        .collect();
    let mut changes: Vec<ObjectChange> = ids
        .into_iter()
        .filter_map(|id| {
            object_change(
                id,
                before.get(&id.kind, &id.name),
                after.get(&id.kind, &id.name),
            )
        })
        .collect();
    changes.sort_by(|a, b| a.effect.cmp(&b.effect).then_with(|| a.id.cmp(&b.id)));
    changes
}

fn object_change(
    id: &ObjectId,
    before: Option<&Value>,
    after: Option<&Value>,
) -> Option<ObjectChange> {
    let workload = WORKLOADS.contains(&id.kind.as_str());
    let (action, effect, fields) = match (before, after) {
        (None, Some(_)) => (
            Action::Create,
            if workload {
                Effect::Started
            } else if is_known(&id.kind) {
                Effect::Settings
            } else {
                Effect::Unexplained
            },
            Vec::new(),
        ),
        (Some(before), None) => (
            Action::Delete,
            delete_effect(id, before, workload),
            Vec::new(),
        ),
        (Some(before), Some(after)) => {
            let mut fields = Vec::new();
            compare("", before, after, &mut fields);
            fields.retain(|field| !is_noise(&field.path));
            if fields.is_empty() {
                return None;
            }
            let effect = update_effect(&id.kind, workload, before, after, &fields);
            (Action::Update, effect, fields)
        }
        (None, None) => return None,
    };
    Some(ObjectChange {
        id: id.clone(),
        action,
        effect,
        fields,
    })
}

/// The chart version label changes on every object with a new chart.
fn is_noise(path: &str) -> bool {
    path == "metadata.labels.helm.sh/chart"
}

fn delete_effect(id: &ObjectId, before: &Value, workload: bool) -> Effect {
    if id.kind == "PersistentVolumeClaim"
        && before.pointer("/metadata/annotations/helm.sh~1resource-policy") != Some(&"keep".into())
    {
        Effect::DataDeleted
    } else if workload {
        Effect::Stopped
    } else if is_address(&id.kind) {
        Effect::Closed
    } else if is_known(&id.kind) {
        Effect::Settings
    } else {
        Effect::Unexplained
    }
}

fn update_effect(
    kind: &str,
    workload: bool,
    before: &Value,
    after: &Value,
    fields: &[FieldChange],
) -> Effect {
    if fields.iter().any(|field| is_immutable(kind, &field.path)) {
        return Effect::Rejected;
    }
    if is_address(kind)
        && fields.iter().any(|field| {
            [
                "spec.selector",
                "spec.rules",
                "spec.defaultBackend",
                "spec.loadBalancerIP",
                "spec.ports",
                "spec.type",
            ]
            .iter()
            .any(|prefix| under(&field.path, prefix))
                || LOAD_BALANCER_KINDS.contains(&field.path.as_str())
        })
    {
        return Effect::Redirected;
    }
    if fields.iter().any(|field| under(&field.path, SOURCE_RANGES)) {
        return Effect::Filtered;
    }
    let quiet = if fields.iter().all(|field| is_explained(kind, &field.path)) {
        Effect::Settings
    } else {
        Effect::Unexplained
    };
    if !workload {
        return quiet;
    }
    let replicas = |value: &Value| value["spec"]["replicas"].as_u64().unwrap_or(1);
    if replicas(before) > 0 && replicas(after) == 0 {
        return Effect::Stopped;
    }
    if replicas(before) == 0 && replicas(after) > 0 {
        return Effect::Started;
    }
    if fields
        .iter()
        .any(|field| field.path.starts_with("spec.template"))
        && replicas(after) > 0
    {
        return Effect::Restarted;
    }
    if replicas(before) != replicas(after) {
        return Effect::Scaled;
    }
    quiet
}

/// Who a load balancer lets in; everyone when it is not there.
pub(crate) const SOURCE_RANGES: &str = "spec.loadBalancerSourceRanges";

/// What decides how GKE builds the load balancer of a Service.
pub(crate) const LOAD_BALANCER_KINDS: &[&str] = &[
    "metadata.annotations.cloud.google.com/l4-rbs",
    "metadata.annotations.cloud.google.com/load-balancer-type",
    "metadata.annotations.networking.gke.io/load-balancer-type",
];

fn is_address(kind: &str) -> bool {
    matches!(kind, "Service" | "Ingress")
}

fn under(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

/// Kinds that touch nothing that runs when they come or go. Another kind, such
/// as a NetworkPolicy, may.
fn is_known(kind: &str) -> bool {
    matches!(
        kind,
        "ConfigMap"
            | "CronJob"
            | "HorizontalPodAutoscaler"
            | "Ingress"
            | "PersistentVolumeClaim"
            | "PodDisruptionBudget"
            | "ResourceQuota"
            | "Role"
            | "RoleBinding"
            | "Secret"
            | "Service"
            | "ServiceAccount"
    )
}

/// Whether Bicuspid knows what a change of this field does: nothing to what
/// runs, or something a rule looks at.
pub(crate) fn is_explained(kind: &str, path: &str) -> bool {
    let known: &[&str] = match kind {
        "Deployment" | "StatefulSet" | "DaemonSet" => &[
            "metadata",
            "spec.minReadySeconds",
            "spec.progressDeadlineSeconds",
            "spec.replicas",
            "spec.revisionHistoryLimit",
            "spec.strategy",
            "spec.template",
        ],
        "Service" => &[
            "metadata.labels",
            "spec.loadBalancerIP",
            SOURCE_RANGES,
            "spec.ports",
            "spec.selector",
            "spec.sessionAffinity",
            "spec.type",
        ],
        "Ingress" => &["metadata.labels", "spec"],
        // Pods read these when they start.
        "ConfigMap" | "Secret" => &["metadata", "data", "stringData"],
        // Holds from the next time it is due.
        "CronJob" => &["metadata", "spec"],
        "HorizontalPodAutoscaler" => &["metadata", "spec"],
        // Holds only for what is created later.
        "ResourceQuota" => &["metadata", "spec.hard"],
        _ => &["metadata.labels"],
    };
    known.iter().any(|prefix| under(path, prefix))
        || kind == "Service" && LOAD_BALANCER_KINDS.contains(&path)
}

/// Fields the API server never lets an update change.
fn is_immutable(kind: &str, path: &str) -> bool {
    let under = |prefix: &str| under(path, prefix);
    match kind {
        "StatefulSet" => [
            "spec.selector",
            "spec.serviceName",
            "spec.podManagementPolicy",
            "spec.volumeClaimTemplates",
        ]
        .iter()
        .any(|prefix| under(prefix)),
        "Deployment" | "DaemonSet" => under("spec.selector"),
        "PersistentVolumeClaim" => ["spec.accessModes", "spec.storageClassName", "spec.selector"]
            .iter()
            .any(|prefix| under(prefix)),
        "Job" => under("spec.template") || under("spec.selector"),
        "RoleBinding" => under("roleRef"),
        _ => false,
    }
}

/// Lists the leaves that differ. Lists of named entries (containers, env,
/// ports, volumes) are matched by name, so one new entry is one change.
pub(crate) fn compare(path: &str, before: &Value, after: &Value, out: &mut Vec<FieldChange>) {
    if before == after {
        return;
    }
    match (before, after) {
        (Value::Object(old), Value::Object(new)) => {
            let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
            for key in keys {
                let path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                pair(&path, old.get(key), new.get(key), out);
            }
        }
        (Value::Array(old), Value::Array(new)) => {
            if let (Some(old), Some(new)) = (by_name(old), by_name(new)) {
                let names: BTreeSet<&str> = old.iter().chain(&new).map(|(name, _)| *name).collect();
                for name in names {
                    let find = |list: &[(&str, &Value)]| -> Option<Value> {
                        list.iter()
                            .find(|(candidate, _)| *candidate == name)
                            .map(|(_, value)| (*value).clone())
                    };
                    pair(
                        &format!("{path}[{name}]"),
                        find(&old).as_ref(),
                        find(&new).as_ref(),
                        out,
                    );
                }
            } else if old.len() == new.len() {
                for (index, (old, new)) in old.iter().zip(new).enumerate() {
                    compare(&format!("{path}[{index}]"), old, new, out);
                }
            } else {
                out.push(change(path, Some(before), Some(after)));
            }
        }
        _ => out.push(change(path, Some(before), Some(after))),
    }
}

fn pair(path: &str, before: Option<&Value>, after: Option<&Value>, out: &mut Vec<FieldChange>) {
    match (before, after) {
        (Some(before), Some(after)) => compare(path, before, after, out),
        (None, None) => {}
        // The rules know a map such as the annotations by its keys, so it is
        // read key by key when all of it comes or goes too.
        (Some(map), None) if is_plain_map(map) => compare(path, map, &json!({}), out),
        (None, Some(map)) if is_plain_map(map) => compare(path, &json!({}), map, out),
        (before, after) => out.push(change(path, before, after)),
    }
}

fn is_plain_map(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        !map.is_empty()
            && !map.contains_key("name")
            && !map
                .values()
                .any(|entry| entry.is_object() || entry.is_array())
    })
}

fn by_name(list: &[Value]) -> Option<Vec<(&str, &Value)>> {
    let named: Vec<(&str, &Value)> = list
        .iter()
        .map(|entry| Some((entry.get("name")?.as_str()?, entry)))
        .collect::<Option<_>>()?;
    let unique: BTreeSet<&str> = named.iter().map(|(name, _)| *name).collect();
    // Kubernetes allows a repeated env name; matching by name would lose one.
    (unique.len() == named.len()).then_some(named)
}

fn change(path: &str, before: Option<&Value>, after: Option<&Value>) -> FieldChange {
    FieldChange {
        path: path.to_owned(),
        before: before.map(show),
        after: after.map(show),
    }
}

fn show(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        // `{name: X, value: Z}` reads as Z, because the path already says X.
        Value::Object(map) if map.len() == 2 && map.contains_key("name") => {
            match map.get("value") {
                Some(Value::String(text)) => text.clone(),
                _ => value.to_string(),
            }
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(yaml: &str) -> ManifestSet {
        ManifestSet::parse_yaml(yaml).unwrap()
    }

    fn deployment(replicas: u32, image: &str, env: &str) -> ManifestSet {
        set(&format!(
            "kind: Deployment\nmetadata: {{name: d}}\nspec:\n  replicas: {replicas}\n  selector: {{matchLabels: {{a: b}}}}\n  template:\n    spec:\n      containers:\n        - {{name: c, image: \"{image}\", env: [{env}]}}\n"
        ))
    }

    #[test]
    fn a_new_env_entry_is_one_change_with_a_restart() {
        let before = deployment(1, "a:1", "{name: A, value: x}");
        let after = deployment(1, "a:1", "{name: NEW_MODE, value: z}, {name: A, value: x}");
        let changes = diff(&before, &after);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].effect, Effect::Restarted);
        assert_eq!(
            changes[0].fields,
            [FieldChange {
                path: "spec.template.spec.containers[c].env[NEW_MODE]".into(),
                before: None,
                after: Some("z".into()),
            }]
        );
    }

    #[test]
    fn effects() {
        let effect = |before: &ManifestSet, after: &ManifestSet| diff(before, after)[0].effect;
        let one = deployment(1, "a:1", "");
        assert_eq!(effect(&one, &deployment(3, "a:1", "")), Effect::Scaled);
        assert_eq!(effect(&one, &deployment(0, "a:2", "")), Effect::Stopped);
        assert_eq!(
            effect(&deployment(0, "a:1", ""), &deployment(1, "a:2", "")),
            Effect::Started
        );
        assert_eq!(
            effect(&deployment(0, "a:1", ""), &deployment(0, "a:2", "")),
            Effect::Settings
        );
        assert_eq!(effect(&one, &ManifestSet::default()), Effect::Stopped);
        let claim = set("kind: PersistentVolumeClaim\nmetadata: {name: p}\n");
        assert_eq!(effect(&claim, &ManifestSet::default()), Effect::DataDeleted);
        let kept = set(
            "kind: PersistentVolumeClaim\nmetadata: {name: p, annotations: {helm.sh/resource-policy: keep}}\n",
        );
        assert_eq!(effect(&kept, &ManifestSet::default()), Effect::Settings);
        let service = |spec: &str| {
            set(&format!(
                "kind: Service\nmetadata: {{name: s}}\nspec: {{{spec}}}\n"
            ))
        };
        assert_eq!(
            effect(
                &service("selector: {g: main}"),
                &service("selector: {g: next}")
            ),
            Effect::Redirected
        );
        assert_eq!(
            effect(&service("a: 1"), &service("a: 2")),
            Effect::Unexplained
        );
        assert_eq!(
            effect(&service("a: 1"), &ManifestSet::default()),
            Effect::Closed
        );
    }

    #[test]
    fn a_changed_selector_is_rejected() {
        let before = deployment(1, "a:1", "");
        let after = set(&serde_json::to_string(&before.get("Deployment", "d"))
            .unwrap()
            .replace("\"b\"", "\"c\""));
        assert_eq!(diff(&before, &after)[0].effect, Effect::Rejected);
    }

    #[test]
    fn the_chart_label_alone_is_no_change() {
        let chart = |version: &str| {
            set(&format!(
                "kind: Service\nmetadata: {{name: s, labels: {{helm.sh/chart: shop-{version}}}}}\n"
            ))
        };
        assert!(diff(&chart("0.1.0"), &chart("0.2.0")).is_empty());
    }
}
