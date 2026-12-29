//! Kubernetes objects as Cutover sees them. Everything enters through `parse_*`,
//! which also hides secrets, so no later code can show one.

use std::{
    collections::BTreeMap,
    fmt,
    sync::{LazyLock, OnceLock},
};

use anyhow::{Context, Result};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ObjectId {
    pub kind: String,
    pub name: String,
}

impl ObjectId {
    pub fn new(kind: &str, name: impl Into<String>) -> Self {
        Self {
            kind: kind.to_owned(),
            name: name.into(),
        }
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.kind, self.name)
    }
}

/// The objects of one Helm release in one namespace, with secrets hidden.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ManifestSet(BTreeMap<ObjectId, Value>);

/// Written as a list, because a JSON map key must be a string.
impl Serialize for ManifestSet {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.values())
    }
}

/// Reading a snapshot goes through the same door as reading a cluster.
impl<'de> Deserialize<'de> for ManifestSet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_values(Vec::<Value>::deserialize(deserializer)?))
    }
}

impl ManifestSet {
    /// Parses the YAML stream `helm template` and `helm get manifest` print.
    pub fn parse_yaml(text: &str) -> Result<Self> {
        let documents: Vec<Value> = serde_saphyr::from_multiple(text)
            .map_err(|error| anyhow::anyhow!("{error}"))
            .context("マニフェストを YAML として読めません")?;
        Ok(Self::from_values(documents))
    }

    /// Parses `kubectl get -o json`, a `List` or a single object.
    pub fn parse_kubectl(text: &str) -> Result<Self> {
        let value: Value =
            serde_json::from_str(text).context("kubectl の出力を JSON として読めません")?;
        Ok(Self::from_values(match value {
            Value::Object(mut map) if map.contains_key("items") => match map.remove("items") {
                Some(Value::Array(items)) => items,
                _ => Vec::new(),
            },
            other => vec![other],
        }))
    }

    fn from_values(values: Vec<Value>) -> Self {
        Self(
            values
                .into_iter()
                .filter_map(|mut value| {
                    let id = ObjectId::new(
                        value.get("kind")?.as_str()?,
                        value.pointer("/metadata/name")?.as_str()?,
                    );
                    hide_secrets(&id.kind, &mut value);
                    Some((id, value))
                })
                .collect(),
        )
    }

    pub fn get(&self, kind: &str, name: &str) -> Option<&Value> {
        self.0.get(&ObjectId::new(kind, name))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ObjectId, &Value)> {
        self.0.iter()
    }

    pub fn of_kind<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = (&'a str, &'a Value)> {
        self.0
            .iter()
            .filter(move |(id, _)| id.kind == kind)
            .map(|(id, value)| (id.name.as_str(), value))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The component label the chart puts on every workload.
pub fn component(value: &Value) -> Option<&str> {
    value
        .pointer("/metadata/labels/app.kubernetes.io~1name")
        .and_then(Value::as_str)
}

const HIDDEN: &str = "非表示";

/// Hides a value but keeps "same or different" within this process. The salt is
/// random and never stored, so the mark cannot be used to guess the value.
fn mark(value: &str) -> String {
    static SALT: OnceLock<[u8; 32]> = OnceLock::new();
    if value.starts_with("‹非表示:") && value.ends_with('›') {
        return value.to_owned();
    }
    let salt = SALT.get_or_init(|| {
        let mut salt = [0; 32];
        // Without randomness every mark would be guessable: use one mark for all.
        if getrandom::fill(&mut salt).is_err() {
            salt = [0; 32];
        }
        salt
    });
    if salt == &[0; 32] {
        return format!("‹{HIDDEN}:----›");
    }
    let digest = Sha256::new()
        .chain_update(salt)
        .chain_update(value.as_bytes())
        .finalize();
    format!(
        "‹{HIDDEN}:{:02x}{:02x}{:02x}›",
        digest[0], digest[1], digest[2]
    )
}

fn regex(pattern: &str) -> Regex {
    #[allow(clippy::expect_used, reason = "constant patterns, covered by tests")]
    Regex::new(pattern).expect("valid pattern")
}

static SENSITIVE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(secret|token|passw(or)?d|passphrase|credential|(private|api|access|stream|signing|encryption|session|master|license|hmac|jwt|service[-_]?account)[-_]?key|[-_]key$|authorization|webhook|cookie|[-_]dsn$)",
    )
});
/// Names that match `SENSITIVE_NAME` but hold a reference, a path or a number.
/// The keys are those of Kubernetes and the chart, as they are written there:
/// an `AUTH_SECRET` in the environment is a secret.
static HARMLESS_NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(^|\.)(secretName|secretRef|secretKeyRef|existingSecret|authSecret|envFromSecret|automountServiceAccountToken|asr-identity-token)$|(?i:token[-_]?(ttl|expir|file|path)|ttl|_file$|_path$|tls[-_]key$)",
    )
});
/// What well-known services hand out, wherever it turns up.
static KNOWN_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}|xox[abeprs]-[A-Za-z0-9-]{10,}|AKIA[A-Z0-9]{12,}|AIza[A-Za-z0-9_-]{30,}|ya29\.[A-Za-z0-9_-]{10,}|hooks\.slack\.com/services/[A-Za-z0-9/_-]+)",
    )
});
static BEARER: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(bearer|basic) +([A-Za-z0-9._~+/=-]{8,})"));
static JWT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*"));
static URL_PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| regex(r"([a-zA-Z][a-zA-Z0-9+.-]*://)([^/\s:@]*):([^/\s@]+)@"));
static PEM: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----")
});

pub(crate) fn is_sensitive_name(name: &str) -> bool {
    SENSITIVE_NAME.is_match(name) && !HARMLESS_NAME.is_match(name)
}

fn hide_secrets(kind: &str, value: &mut Value) {
    if let Some(annotations) = value
        .pointer_mut("/metadata/annotations")
        .and_then(Value::as_object_mut)
    {
        // It repeats the whole object, a Secret's data included.
        annotations.remove("kubectl.kubernetes.io/last-applied-configuration");
    }
    if let Some(metadata) = value.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.remove("managedFields");
    }
    if kind == "Secret" {
        for field in ["data", "stringData"] {
            if let Some(entries) = value.get_mut(field).and_then(Value::as_object_mut) {
                for (_, entry) in entries.iter_mut() {
                    hide_value(entry);
                }
            }
        }
    }
    hide_in(value);
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Hides a whole value, whatever it looks like.
pub(crate) fn hide_value(value: &mut Value) {
    // Nothing to hide, and "not set" has to stay visible.
    if value.is_null() || value == "" {
        return;
    }
    *value = Value::String(mark(&plain(value)));
}

/// Walks any JSON value and hides what looks like a secret.
pub(crate) fn hide_in(value: &mut Value) {
    match value {
        Value::Object(map) => {
            // `{name: X_TOKEN, value: …}`, the shape of a container's env.
            let named_secret = map
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(is_sensitive_name);
            for (key, entry) in map.iter_mut() {
                let hide = (named_secret && key == "value") || is_sensitive_name(key);
                match entry {
                    Value::String(text) if hide && !text.is_empty() => *text = mark(text),
                    Value::Number(number) if hide => {
                        *entry = Value::String(mark(&number.to_string()))
                    }
                    _ => hide_in(entry),
                }
            }
        }
        Value::Array(items) => {
            let mut hide_next = false;
            for item in items.iter_mut() {
                match item {
                    Value::String(text) => {
                        if hide_next && !text.starts_with("--") {
                            *text = mark(text);
                            hide_next = false;
                            continue;
                        }
                        // `--auth-token VALUE` and `--auth-token=VALUE`.
                        hide_next = false;
                        if let Some(flag) = text.strip_prefix("--") {
                            match flag.split_once('=') {
                                Some((name, secret)) if is_sensitive_name(name) => {
                                    *text = format!("--{name}={}", mark(secret));
                                    continue;
                                }
                                None => hide_next = is_sensitive_name(flag),
                                _ => {}
                            }
                        }
                        *text = hide_text(text);
                    }
                    other => hide_in(other),
                }
            }
        }
        Value::String(text) => *text = hide_text(text),
        _ => {}
    }
}

pub(crate) fn hide_text(text: &str) -> String {
    let trimmed = text.trim_start();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(mut nested) = serde_json::from_str::<Value>(text)
    {
        hide_in(&mut nested);
        return nested.to_string();
    }
    let text = PEM.replace_all(text, |found: &regex_lite::Captures| mark(&found[0]));
    let text = JWT.replace_all(&text, |found: &regex_lite::Captures| mark(&found[0]));
    let text = KNOWN_TOKEN.replace_all(&text, |found: &regex_lite::Captures| mark(&found[0]));
    let text = BEARER.replace_all(&text, |found: &regex_lite::Captures| {
        format!("{} {}", &found[1], mark(&found[2]))
    });
    URL_PASSWORD
        .replace_all(&text, |found: &regex_lite::Captures| {
            format!("{}{}:{}@", &found[1], &found[2], mark(&found[3]))
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const JWT_SAMPLE: &str = "eyJhbGciOiJIUzI1NiJ9.eyJhcHBJZCI6IjExMSJ9.c2lnbmF0dXJl";

    #[test]
    fn no_secret_survives_parsing() {
        let yaml = format!(
            r#"
kind: Secret
metadata: {{name: s, annotations: {{kubectl.kubernetes.io/last-applied-configuration: 'hunter2'}}}}
data: {{password: aHVudGVyMg==}}
stringData: {{plain: hunter2}}
---
kind: Deployment
metadata: {{name: d}}
spec:
  template:
    spec:
      containers:
        - args: [--auth-token, hunter2, --stream-token=hunter2, --token, "{JWT_SAMPLE}", --asr-identity-token, --work-dir, /tmp/x]
          env:
            - {{name: DB_PASSWORD, value: hunter2}}
            - {{name: REDIS_URL, value: "redis://user:hunter2@redis:6379"}}
            - {{name: FREE_TEXT, value: "bearer {JWT_SAMPLE}"}}
            - {{name: HEADER, value: "Bearer hunter2-hunter2"}}
            - {{name: ALERTS, value: "https://hooks.slack.com/services/T0/B0/hunter2"}}
            - {{name: MODEL, value: "sk-hunter2hunter2hunter2"}}
---
kind: ConfigMap
metadata: {{name: c}}
data:
  types.json: '{{"a":{{"env":[{{"name":"API_KEY","value":"hunter2"}}],"apiKey":"hunter2","port":8080}}}}'
"#
        );
        let set = ManifestSet::parse_yaml(&yaml).unwrap();
        let shown = serde_json::to_string(&set).unwrap();
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(!shown.contains("aHVudGVyMg"), "{shown}");
        assert!(!shown.contains("eyJ"), "{shown}");
        // What is not a secret stays readable.
        assert!(
            shown.contains("/tmp/x") && shown.contains("8080") && shown.contains("redis://user:")
        );
    }

    #[test]
    fn hidden_values_still_compare() {
        let secret = |value: &str| {
            ManifestSet::parse_yaml(&format!(
                "kind: Secret\nmetadata: {{name: s}}\nstringData: {{a: {value}}}\n"
            ))
            .unwrap()
        };
        assert_eq!(secret("one"), secret("one"));
        assert_ne!(secret("one"), secret("two"));
    }

    #[test]
    fn a_snapshot_round_trip_keeps_the_marks() {
        let set = ManifestSet::parse_yaml(
            "kind: Secret\nmetadata: {name: s}\nstringData: {a: hunter2}\n",
        )
        .unwrap();
        let text = serde_json::to_string(&set).unwrap();
        assert_eq!(serde_json::from_str::<ManifestSet>(&text).unwrap(), set);
    }

    #[test]
    fn names_that_only_refer_to_a_secret_stay_readable() {
        for name in [
            "secretName",
            "authSecret",
            "AUTH_MAX_TOKEN_TTL_SECONDS",
            "envFromSecret",
            "relay.tls.secretName",
            "topologyKey",
            "key",
            "TOKEN_FILE",
            "tls-key",
            "asr-identity-token",
        ] {
            assert!(!is_sensitive_name(name), "{name}");
        }
        for name in [
            "AUTH_RELAY_TOKEN",
            "clickhousePassword",
            "auth-token",
            "QDRANT_API_KEY",
            "AUTH_SECRET",
            "NEXTAUTH_SECRET",
            "LIVEKIT_SECRET_REF",
            "OPENAI_KEY",
            "SLACK_WEBHOOK_URL",
            "TOKEN_URL",
            "temporaryApps.signingKey",
        ] {
            assert!(is_sensitive_name(name), "{name}");
        }
    }
}
